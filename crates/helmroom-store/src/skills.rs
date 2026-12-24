use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::clock::Timestamp;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::security::sanitize_user_text;
use helmroom_core::skills::{
    AttachedSkillRef, CreateSkillProposalRequest, CreateSkillRequest, DiscoveredLocalSkill,
    ImportSkillRequest, MAX_SKILL_PROPOSAL_REVIEW_NOTE_BYTES, MAX_SKILL_REL_PATH_DEPTH,
    SKILL_FILE_MAX_BYTES, SKILL_TOTAL_MAX_BYTES, SkillAttachment, SkillAttachmentScope,
    SkillFileContent, SkillFileMeta, SkillId, SkillProposalFileChange, SkillProposalId,
    SkillProposalKind, SkillProposalStatus, SkillProposalSummary, SkillPullRecord, SkillSummary,
    UpdateSkillRequest, default_skill_md_template, disambiguate_skill_slug,
    parse_skill_md_frontmatter, resolve_create_skill_slug, slugify_skill_name,
    validate_skill_proposal_request, validate_skill_rel_path, validate_skill_slug,
};
use helmroom_core::types::{InboxId, InboxKind, MissionId, ProjectId, WorkerId, WorkspaceId};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use crate::db::{
    CaptainStore, insert_audit_tx, insert_event_tx, is_unique_violation, map_sql_err,
    set_dir_mode_0700, truncate_chars, verify_principal_alive_tx,
};

pub const MAX_SKILL_FILES: usize = 200;
pub const MAX_SKILL_FILE_BYTES: u64 = SKILL_FILE_MAX_BYTES;
pub const MAX_SKILL_TOTAL_BYTES: u64 = SKILL_TOTAL_MAX_BYTES;
const MAX_DISCOVER_ENTRIES_PER_ROOT: usize = 100;
const MAX_SLUG_DISAMBIGUATION_SUFFIX: u32 = 99;
const SKILL_SELECT_COLS: &str = "id, workspace_id, slug, name, description, default_global, source_path, file_count, total_bytes, created_by, created_at, updated_at";
const SKILL_PROPOSAL_SELECT_COLS: &str = "id, workspace_id, kind, target_skill_id, slug, name, description, default_global, files_json, rationale, proposed_by, mission_id, worker_id, status, reviewed_by, review_note, created_at, updated_at";

impl CaptainStore {
    #[must_use]
    pub fn skills_dir(&self) -> PathBuf {
        let base = self
            .db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        base.join("skills")
    }

    pub fn skill_folder_path(&self, slug: &str) -> Result<PathBuf, CaptainError> {
        let clean = validate_skill_slug(slug)?;
        Ok(self.skills_dir().join(clean))
    }

    fn ensure_skills_root(&self) -> Result<PathBuf, CaptainError> {
        let root = self.skills_dir();
        fs::create_dir_all(&root).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed creating skills directory: {err}"),
                "Check directory permissions for --data-dir.",
            )
        })?;
        set_dir_mode_0700(&root)?;
        Ok(root)
    }

    pub fn list_skills(
        &self,
        principal: &Principal,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
        worker_id: Option<&WorkerId>,
        query: Option<&str>,
    ) -> Result<Vec<SkillSummary>, CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        if let Some(mid) = mission_id {
            principal.require_mission_access(mid)?;
        }
        let skills_root = self.skills_dir();
        let conn = self.read_conn();

        let effective_ids: Option<BTreeSet<String>> =
            if project_id.is_some() || mission_id.is_some() || worker_id.is_some() {
                let mut resolved_mission = mission_id.cloned();
                if resolved_mission.is_none()
                    && let Some(wid) = worker_id
                {
                    let m_raw: Option<String> = conn
                        .query_row(
                            "SELECT mission_id FROM workers WHERE workspace_id = ?1 AND id = ?2",
                            params![principal.workspace_id.as_str(), wid.as_str()],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(map_sql_err)?;
                    if let Some(m_str) = m_raw {
                        let parsed = MissionId::parse(&m_str)?;
                        principal.require_mission_access(&parsed)?;
                        resolved_mission = Some(parsed);
                    }
                }
                let mut resolved_project = project_id.cloned();
                if resolved_project.is_none()
                    && let Some(ref mid) = resolved_mission
                {
                    let p_raw: Option<Option<String>> = conn
                        .query_row(
                            "SELECT project_id FROM missions WHERE workspace_id = ?1 AND id = ?2",
                            params![principal.workspace_id.as_str(), mid.as_str()],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(map_sql_err)?;
                    if let Some(Some(p_str)) = p_raw
                        && !p_str.trim().is_empty()
                    {
                        resolved_project = Some(ProjectId::parse(&p_str)?);
                    }
                }
                let refs = resolve_skills_for_node_conn(
                    &conn,
                    &skills_root,
                    &principal.workspace_id,
                    resolved_project.as_ref(),
                    resolved_mission.as_ref(),
                    worker_id,
                )?;
                Some(
                    refs.into_iter()
                        .map(|r| r.id.as_str().to_string())
                        .collect(),
                )
            } else {
                None
            };

        let mut stmt = conn
            .prepare(&format!(
                "SELECT {SKILL_SELECT_COLS} FROM skills WHERE workspace_id = ?1 ORDER BY slug ASC"
            ))
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![principal.workspace_id.as_str()], map_skill_row)
            .map_err(map_sql_err)?;

        let all_attachments = load_workspace_attachments_conn(&conn, &principal.workspace_id)?;
        let all_pulls = load_workspace_pulls_conn(&conn, &principal.workspace_id)?;
        let needle = query
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_ascii_lowercase);

        let mut out = Vec::new();
        for row in rows {
            let mut skill = row.map_err(map_sql_err)??;
            skill.disk_path = skills_root.join(&skill.slug).display().to_string();
            if let Some(ref allowed) = effective_ids
                && !allowed.contains(skill.id.as_str())
            {
                continue;
            }
            if let Some(ref q) = needle {
                let hay = format!(
                    "{} {} {}",
                    skill.slug.to_ascii_lowercase(),
                    skill.name.to_ascii_lowercase(),
                    skill.description.to_ascii_lowercase()
                );
                if !hay.contains(q) {
                    continue;
                }
            }
            if let Some(atts) = all_attachments.get(skill.id.as_str()) {
                skill.attachments = atts.clone();
            }
            if let Some(pulls) = all_pulls.get(skill.id.as_str()) {
                apply_skill_pulls(&mut skill, pulls.clone());
            }
            out.push(skill);
        }
        Ok(out)
    }

    pub fn record_skill_pull(
        &self,
        workspace_id: &WorkspaceId,
        id_or_slug: &str,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        run_id: Option<&str>,
        source: &str,
    ) -> Result<bool, CaptainError> {
        let trimmed_key = id_or_slug.trim();
        if trimmed_key.is_empty() {
            return Ok(false);
        }
        let now = self.clock.now();
        let now_secs = now.unix_secs();
        let worker_key = worker_id.map_or("", WorkerId::as_str);
        let clean_run_id = run_id.map(str::trim).filter(|s| !s.is_empty());
        let clean_source = if source.trim().is_empty() {
            "unknown"
        } else {
            source.trim()
        };

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;

        let found: Option<(String, String)> = tx
            .query_row(
                "SELECT id, slug FROM skills WHERE workspace_id = ?1 AND (id = ?2 OR slug = ?2)",
                params![workspace_id.as_str(), trimmed_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some((skill_id, slug)) = found else {
            tx.commit().map_err(map_sql_err)?;
            return Ok(false);
        };

        if let Some(rid) = clean_run_id {
            let inserted = tx
                .execute(
                    "INSERT OR IGNORE INTO skill_pull_runs (workspace_id, skill_id, mission_id, worker_id, run_id, source, pulled_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        workspace_id.as_str(),
                        skill_id,
                        mission_id.as_str(),
                        worker_key,
                        rid,
                        clean_source,
                        now_secs,
                    ],
                )
                .map_err(map_sql_err)?;
            if inserted == 0 {
                tx.commit().map_err(map_sql_err)?;
                return Ok(false);
            }
        }

        tx.execute(
            "INSERT INTO skill_pulls (workspace_id, skill_id, mission_id, worker_id, pull_count, last_pulled_at) \
             VALUES (?1, ?2, ?3, ?4, 1, ?5) \
             ON CONFLICT(workspace_id, skill_id, mission_id, worker_id) \
             DO UPDATE SET \
               pull_count = pull_count + 1, \
               last_pulled_at = MAX(last_pulled_at, excluded.last_pulled_at)",
            params![
                workspace_id.as_str(),
                skill_id,
                mission_id.as_str(),
                worker_key,
                now_secs,
            ],
        )
        .map_err(map_sql_err)?;

        let (actor_type, actor_id) = match worker_id {
            Some(wid) => (ActorType::Worker, format!("worker:{}", wid.as_str())),
            None => (
                ActorType::Captain,
                format!("captain:{}", mission_id.as_str()),
            ),
        };
        let payload = serde_json::json!({
            "skill_id": skill_id,
            "slug": slug,
            "mission_id": mission_id.as_str(),
            "worker_id": worker_id.map(WorkerId::as_str),
            "source": clean_source,
        })
        .to_string();
        insert_event_tx(
            &tx,
            workspace_id,
            Some(mission_id),
            worker_id,
            actor_type,
            &actor_id,
            "skill.pulled",
            &payload,
            now,
        )?;

        tx.commit().map_err(map_sql_err)?;
        Ok(true)
    }

    #[must_use]
    pub fn active_run_id_for_node(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
    ) -> Option<String> {
        let conn = self.read_conn();
        let res = match worker_id {
            Some(wid) => conn
                .query_row(
                    "SELECT id FROM agent_runs WHERE workspace_id = ?1 AND mission_id = ?2 AND worker_id = ?3 AND status = 'running' ORDER BY COALESCE(started_at, created_at) DESC, created_at DESC LIMIT 1",
                    params![workspace_id.as_str(), mission_id.as_str(), wid.as_str()],
                    |r| r.get::<_, String>(0),
                )
                .optional(),
            None => conn
                .query_row(
                    "SELECT id FROM agent_runs WHERE workspace_id = ?1 AND mission_id = ?2 AND worker_id IS NULL AND status = 'running' ORDER BY COALESCE(started_at, created_at) DESC, created_at DESC LIMIT 1",
                    params![workspace_id.as_str(), mission_id.as_str()],
                    |r| r.get::<_, String>(0),
                )
                .optional(),
        };
        res.ok().flatten()
    }

    pub fn get_skill(
        &self,
        principal: &Principal,
        id_or_slug: &str,
    ) -> Result<SkillSummary, CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        let key = sanitize_skill_lookup_key(id_or_slug)?;
        let skills_root = self.skills_dir();
        let conn = self.read_conn();
        load_skill_summary_conn(&conn, &skills_root, &principal.workspace_id, &key)
    }

    pub fn create_skill(
        &self,
        principal: &Principal,
        req: &CreateSkillRequest,
    ) -> Result<SkillSummary, CaptainError> {
        principal.require_scope(Scope::WorkspaceWrite)?;
        if req.default_global && !is_operator_or_system(principal) {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                "Only a human operator may create global skills.",
                "Omit `--global` or create the global skill as a signed-in human operator.",
            ));
        }

        let explicit_name = req
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| sanitize_user_text("name", s, 120))
            .transpose()?;
        let explicit_desc = req
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| sanitize_user_text("description", s, 500))
            .transpose()?;

        let (base_slug, auto_derived) =
            resolve_create_skill_slug(req.slug.as_deref(), explicit_name.as_deref())?;
        let skills_root = self.ensure_skills_root()?;

        let mut base_staged_files: BTreeMap<String, (String, bool)> = BTreeMap::new();
        for f in &req.files {
            let rel = validate_skill_rel_path(&f.path)?;
            if u64::try_from(f.content.len()).unwrap_or(u64::MAX) > MAX_SKILL_FILE_BYTES {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("File '{rel}' exceeds the 1 MiB per-file limit."),
                    "Keep individual skill files under 1 MiB.",
                ));
            }
            base_staged_files.insert(rel, (f.content.clone(), f.executable));
        }

        if let Some(ref md) = req.skill_md
            && !md.trim().is_empty()
            && u64::try_from(md.len()).unwrap_or(u64::MAX) > MAX_SKILL_FILE_BYTES
        {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "SKILL.md exceeds the 1 MiB per-file limit.",
                "Shorten SKILL.md or split large docs into `references/`.",
            ));
        }

        let id = SkillId::parse(&format!(
            "skl-{}",
            &Uuid::new_v4().simple().to_string()[..8]
        ))?;
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let slug = resolve_available_slug_tx(
            &tx,
            &skills_root,
            &principal.workspace_id,
            &base_slug,
            auto_derived,
        )?;
        let skill_dir = skills_root.join(&slug);

        let mut staged_files = base_staged_files;
        let skill_md_content = if let Some(ref md) = req.skill_md
            && !md.trim().is_empty()
        {
            md.clone()
        } else if let Some((existing_md, _)) = staged_files.get("SKILL.md") {
            existing_md.clone()
        } else {
            default_skill_md_template(
                &slug,
                explicit_name.as_deref().unwrap_or(&slug),
                explicit_desc.as_deref().unwrap_or(""),
            )
        };
        staged_files.insert("SKILL.md".to_string(), (skill_md_content.clone(), false));

        if staged_files.len() > MAX_SKILL_FILES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Skill exceeds the maximum of {MAX_SKILL_FILES} files."),
                "Reduce the number of files in this skill folder.",
            ));
        }
        let total_staged_bytes: u64 = staged_files
            .values()
            .map(|(c, _)| u64::try_from(c.len()).unwrap_or(0))
            .sum();
        if total_staged_bytes > MAX_SKILL_TOTAL_BYTES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Skill exceeds the 10 MiB total size limit.",
                "Trim large files or binary payloads.",
            ));
        }

        let parsed = parse_skill_md_frontmatter(&slug, &skill_md_content);
        let final_name = explicit_name.unwrap_or(parsed.name);
        let final_desc = explicit_desc.unwrap_or(parsed.description);

        if let Err(err) = write_staged_skill_dir(&skills_root, &skill_dir, &staged_files) {
            let _ = safe_remove_skill_dir(&skills_root, &slug);
            return Err(err);
        }

        let (file_count, total_bytes) = match scan_skill_dir_stats(&skill_dir) {
            Ok(stats) => stats,
            Err(err) => {
                let _ = safe_remove_skill_dir(&skills_root, &slug);
                return Err(err);
            }
        };

        let db_insert = tx.execute(
            "INSERT INTO skills (id, workspace_id, slug, name, description, default_global, source_path, file_count, total_bytes, created_by, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', ?7, ?8, ?9, ?10, ?10)",
            params![
                id.as_str(),
                principal.workspace_id.as_str(),
                slug,
                final_name,
                final_desc,
                i64::from(req.default_global),
                i64::from(file_count),
                i64::try_from(total_bytes).unwrap_or(i64::MAX),
                principal.actor_id,
                now.unix_secs(),
            ],
        );
        if let Err(err) = db_insert {
            let _ = safe_remove_skill_dir(&skills_root, &slug);
            if is_unique_violation(&err) {
                return Err(CaptainError::new(
                    ErrorCode::Conflict,
                    format!("Skill with slug '{slug}' already exists."),
                    "Choose a different slug or edit the existing skill.",
                ));
            }
            return Err(map_sql_err(err));
        }
        if let Err(err) = insert_event_tx(
            &tx,
            &principal.workspace_id,
            None,
            None,
            principal.actor_type,
            &principal.actor_id,
            "skill.created",
            &format!("Created skill '{slug}' ({final_name})"),
            now,
        ) {
            let _ = safe_remove_skill_dir(&skills_root, &slug);
            return Err(err);
        }
        if let Err(err) = insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "skill.create",
            id.as_str(),
            &format!("created skill {slug} (global={})", req.default_global),
            now,
        ) {
            let _ = safe_remove_skill_dir(&skills_root, &slug);
            return Err(err);
        }
        if let Err(err) = tx.commit().map_err(map_sql_err) {
            let _ = safe_remove_skill_dir(&skills_root, &slug);
            return Err(err);
        }
        load_skill_summary_conn(&conn, &skills_root, &principal.workspace_id, id.as_str())
    }

    pub fn update_skill(
        &self,
        principal: &Principal,
        id_or_slug: &str,
        req: &UpdateSkillRequest,
    ) -> Result<SkillSummary, CaptainError> {
        principal.require_scope(Scope::WorkspaceWrite)?;
        let key = sanitize_skill_lookup_key(id_or_slug)?;
        let skills_root = self.skills_dir();
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let existing = load_skill_summary_conn(&tx, &skills_root, &principal.workspace_id, &key)?;
        require_skill_write_permission(principal, &existing, req.default_global == Some(true))?;

        let next_name = match req.name.as_deref() {
            Some(raw) => sanitize_user_text("name", raw, 120)?,
            None => existing.name.clone(),
        };
        let next_desc = match req.description.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    String::new()
                } else {
                    sanitize_user_text("description", trimmed, 500)?
                }
            }
            None => existing.description.clone(),
        };
        let next_global = req.default_global.unwrap_or(existing.default_global);

        tx.execute(
            "UPDATE skills SET name = ?1, description = ?2, default_global = ?3, updated_at = ?4 WHERE workspace_id = ?5 AND id = ?6",
            params![
                next_name,
                next_desc,
                i64::from(next_global),
                now.unix_secs(),
                principal.workspace_id.as_str(),
                existing.id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;

        if req.default_global == Some(false) {
            tx.execute(
                "DELETE FROM skill_attachments WHERE workspace_id = ?1 AND skill_id = ?2 AND scope = 'global'",
                params![principal.workspace_id.as_str(), existing.id.as_str()],
            )
            .map_err(map_sql_err)?;
        }

        insert_event_tx(
            &tx,
            &principal.workspace_id,
            None,
            None,
            principal.actor_type,
            &principal.actor_id,
            "skill.updated",
            &format!("Updated skill '{}' ({next_name})", existing.slug),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "skill.update",
            existing.id.as_str(),
            &format!("updated skill {} (global={next_global})", existing.slug),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        load_skill_summary_conn(
            &conn,
            &skills_root,
            &principal.workspace_id,
            existing.id.as_str(),
        )
    }

    pub fn import_skill_from_dir(
        &self,
        principal: &Principal,
        req: &ImportSkillRequest,
    ) -> Result<SkillSummary, CaptainError> {
        require_operator_or_system(
            principal,
            "Only a human operator may import local skill folders.",
        )?;
        let raw_path = req.path.trim();
        if raw_path.is_empty() || raw_path.contains('\0') {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Local skill directory path cannot be empty.",
                "Pass an existing local skill directory path such as `~/.agents/skills/my-skill`.",
            ));
        }
        let expanded = expand_tilde_path(raw_path);
        let canon_src = fs::canonicalize(&expanded).map_err(|err| {
            CaptainError::new(
                ErrorCode::NotFound,
                format!(
                    "Local skill directory '{}' could not be opened: {err}",
                    expanded.display()
                ),
                "Verify the folder exists and is readable by the Helmroom daemon.",
            )
        })?;
        let src_meta = fs::metadata(&canon_src).map_err(|err| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Failed reading skill directory metadata: {err}"),
                "Provide a valid directory path.",
            )
        })?;
        if !src_meta.is_dir() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Path '{}' is not a directory.", expanded.display()),
                "Pass a directory containing a skill folder (typically with `SKILL.md`).",
            ));
        }

        let slug = match req.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(custom) => validate_skill_slug(custom)?,
            None => {
                let folder_name = expanded
                    .file_name()
                    .or_else(|| canon_src.file_name())
                    .and_then(|s| s.to_str())
                    .unwrap_or("skill");
                slugify_skill_name(folder_name)?
            }
        };

        let collected = collect_import_files(&canon_src)?;
        if collected.is_empty() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Directory '{}' contains no importable regular files.",
                    canon_src.display()
                ),
                "Select a skill folder containing `SKILL.md` or scripts/references.",
            ));
        }

        let skills_root = self.ensure_skills_root()?;
        let dest_dir = skills_root.join(&slug);
        let now = self.clock.now();

        {
            let mut conn = self.conn.lock();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sql_err)?;
            verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
            let exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM skills WHERE workspace_id = ?1 AND slug = ?2",
                    params![principal.workspace_id.as_str(), slug],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            if exists.is_some() {
                return Err(CaptainError::new(
                    ErrorCode::Conflict,
                    format!("Skill with slug '{slug}' already exists in Helmroom."),
                    "Pass `--slug <other-slug>` to import under a different slug.",
                ));
            }
            tx.commit().map_err(map_sql_err)?;
        }

        if dest_dir.exists() {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                format!("Skill folder '{slug}' already exists on disk."),
                "Pass `--slug <other-slug>` to import under a different slug.",
            ));
        }

        if let Err(err) = copy_collected_skill_files(&skills_root, &dest_dir, &collected) {
            let _ = safe_remove_skill_dir(&skills_root, &slug);
            return Err(err);
        }

        let skill_md_text = collected
            .iter()
            .find(|f| f.rel_path == "SKILL.md")
            .and_then(|f| String::from_utf8(f.bytes.clone()).ok())
            .unwrap_or_default();
        let parsed = parse_skill_md_frontmatter(&slug, &skill_md_text);
        let (file_count, total_bytes) = scan_skill_dir_stats(&dest_dir)?;
        let id = SkillId::parse(&format!(
            "skl-{}",
            &Uuid::new_v4().simple().to_string()[..8]
        ))?;

        let db_res: Result<SkillSummary, CaptainError> = (|| {
            let mut conn = self.conn.lock();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sql_err)?;
            verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
            tx.execute(
                "INSERT INTO skills (id, workspace_id, slug, name, description, default_global, source_path, file_count, total_bytes, created_by, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
                params![
                    id.as_str(),
                    principal.workspace_id.as_str(),
                    slug,
                    parsed.name,
                    parsed.description,
                    i64::from(req.default_global),
                    canon_src.display().to_string(),
                    i64::from(file_count),
                    i64::try_from(total_bytes).unwrap_or(i64::MAX),
                    principal.actor_id,
                    now.unix_secs(),
                ],
            )
            .map_err(|err| {
                if is_unique_violation(&err) {
                    CaptainError::new(
                        ErrorCode::Conflict,
                        format!("Skill with slug '{slug}' already exists."),
                        "Pass `--slug <other-slug>` to import under a different slug.",
                    )
                } else {
                    map_sql_err(err)
                }
            })?;
            insert_event_tx(
                &tx,
                &principal.workspace_id,
                None,
                None,
                principal.actor_type,
                &principal.actor_id,
                "skill.created",
                &format!("Imported skill '{slug}' from {}", canon_src.display()),
                now,
            )?;
            insert_audit_tx(
                &tx,
                &principal.workspace_id,
                principal.actor_type,
                &principal.actor_id,
                "skill.import",
                id.as_str(),
                &format!(
                    "imported skill {slug} from {} ({file_count} files)",
                    canon_src.display()
                ),
                now,
            )?;
            tx.commit().map_err(map_sql_err)?;
            load_skill_summary_conn(&conn, &skills_root, &principal.workspace_id, id.as_str())
        })();

        if db_res.is_err() {
            let _ = safe_remove_skill_dir(&skills_root, &slug);
        }
        db_res
    }

    pub fn discover_local_skill_dirs(
        &self,
        principal: &Principal,
    ) -> Result<Vec<DiscoveredLocalSkill>, CaptainError> {
        require_operator_or_system(
            principal,
            "Only a human operator may discover local skill folders.",
        )?;
        let mut roots = Vec::new();
        if let Some(home) = std::env::var_os("HOME") {
            let home_dir = PathBuf::from(home);
            roots.push(home_dir.join(".agents").join("skills"));
            roots.push(home_dir.join(".claude").join("skills"));
        }
        self.discover_local_skill_dirs_in_roots(principal, &roots)
    }

    pub fn discover_local_skill_dirs_in_roots(
        &self,
        principal: &Principal,
        roots: &[PathBuf],
    ) -> Result<Vec<DiscoveredLocalSkill>, CaptainError> {
        require_operator_or_system(
            principal,
            "Only a human operator may discover local skill folders.",
        )?;
        let (existing_slugs, existing_sources) = {
            let conn = self.conn.lock();
            let mut stmt = conn
                .prepare("SELECT slug, source_path FROM skills WHERE workspace_id = ?1")
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![principal.workspace_id.as_str()], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(map_sql_err)?;
            let mut slugs = BTreeSet::new();
            let mut sources = BTreeSet::new();
            for row in rows {
                let (slug, src) = row.map_err(map_sql_err)?;
                slugs.insert(slug);
                if !src.is_empty() {
                    sources.insert(src);
                }
            }
            (slugs, sources)
        };

        let mut seen_canon = BTreeSet::new();
        let mut discovered = Vec::new();

        for root in roots {
            let Ok(entries) = fs::read_dir(root) else {
                continue;
            };
            let mut count = 0usize;
            for entry_res in entries {
                if count >= MAX_DISCOVER_ENTRIES_PER_ROOT {
                    break;
                }
                let Ok(entry) = entry_res else {
                    continue;
                };
                let name_os = entry.file_name();
                let Some(folder_name) = name_os.to_str() else {
                    continue;
                };
                if folder_name.starts_with('.') || is_ignored_skill_dir(folder_name) {
                    continue;
                }
                let entry_path = entry.path();
                let Ok(canon_dir) = fs::canonicalize(&entry_path) else {
                    continue;
                };
                if !canon_dir.is_dir() {
                    continue;
                }
                let canon_str = canon_dir.display().to_string();
                if !seen_canon.insert(canon_str.clone()) {
                    continue;
                }
                count += 1;

                let slug = slugify_skill_name(folder_name).unwrap_or_else(|_| "skill".to_string());
                let skill_md_path = canon_dir.join("SKILL.md");
                let has_skill_md = fs::symlink_metadata(&skill_md_path)
                    .map(|m| m.is_file())
                    .unwrap_or(false);
                let (name, description) = if has_skill_md {
                    let md_text = fs::read(&skill_md_path)
                        .ok()
                        .map(|bytes| {
                            let cap = bytes.len().min(65_536);
                            String::from_utf8_lossy(&bytes[..cap]).into_owned()
                        })
                        .unwrap_or_default();
                    let parsed = parse_skill_md_frontmatter(&slug, &md_text);
                    (parsed.name, parsed.description)
                } else {
                    (folder_name.to_string(), String::new())
                };
                let file_count = count_regular_files_bounded(&canon_dir, MAX_SKILL_FILES);
                let already_imported =
                    existing_slugs.contains(&slug) || existing_sources.contains(&canon_str);
                discovered.push(DiscoveredLocalSkill {
                    source_root: root.display().to_string(),
                    path: entry_path.display().to_string(),
                    slug,
                    name,
                    description,
                    has_skill_md,
                    already_imported,
                    file_count,
                });
            }
        }

        discovered.sort_by(|a, b| {
            b.has_skill_md
                .cmp(&a.has_skill_md)
                .then_with(|| a.slug.cmp(&b.slug))
        });
        Ok(discovered)
    }

    pub fn list_skill_files(
        &self,
        principal: &Principal,
        id_or_slug: &str,
    ) -> Result<(SkillSummary, Vec<SkillFileMeta>), CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        let skill = self.get_skill(principal, id_or_slug)?;
        let skill_dir = self.skill_folder_path(&skill.slug)?;
        if !skill_dir.exists() {
            return Ok((skill, Vec::new()));
        }
        let files = list_skill_files_on_disk(&skill_dir)?;
        Ok((skill, files))
    }

    pub fn read_skill_file(
        &self,
        principal: &Principal,
        id_or_slug: &str,
        rel_path: &str,
    ) -> Result<SkillFileContent, CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        let clean_rel = validate_skill_rel_path(rel_path)?;
        let skill = self.get_skill(principal, id_or_slug)?;
        let skill_dir = self.skill_folder_path(&skill.slug)?;
        let target = resolve_existing_skill_file(&skill_dir, &clean_rel)?;
        let meta = fs::symlink_metadata(&target).map_err(|err| {
            CaptainError::new(
                ErrorCode::NotFound,
                format!(
                    "File '{clean_rel}' not found in skill '{}': {err}",
                    skill.slug
                ),
                "Run `helmroom skill files <slug>` to see available files.",
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                format!("Symlink file '{clean_rel}' is rejected."),
                "Skills must contain only regular files inside the skill directory.",
            ));
        }
        if !meta.is_file() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Path '{clean_rel}' is not a regular file."),
                "Pass a file path rather than a directory.",
            ));
        }
        if meta.len() > MAX_SKILL_FILE_BYTES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("File '{clean_rel}' exceeds the 1 MiB read limit."),
                "Inspect large files directly on disk.",
            ));
        }
        let raw = fs::read(&target).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed reading skill file '{clean_rel}': {err}"),
                "Check file permissions inside the skills directory.",
            )
        })?;
        let executable = is_file_executable(&meta);
        let updated_at = file_mtime_timestamp(&meta);
        let size_bytes = u64::try_from(raw.len()).unwrap_or(meta.len());
        match String::from_utf8(raw) {
            Ok(content) => Ok(SkillFileContent {
                skill_id: skill.id,
                slug: skill.slug,
                path: clean_rel,
                content,
                size_bytes,
                executable,
                is_binary: false,
                updated_at,
            }),
            Err(_) => Ok(SkillFileContent {
                skill_id: skill.id,
                slug: skill.slug,
                path: clean_rel,
                content: String::new(),
                size_bytes,
                executable,
                is_binary: true,
                updated_at,
            }),
        }
    }

    pub fn write_skill_file(
        &self,
        principal: &Principal,
        id_or_slug: &str,
        rel_path: &str,
        content: &str,
        executable: Option<bool>,
    ) -> Result<(SkillSummary, SkillFileContent), CaptainError> {
        principal.require_scope(Scope::WorkspaceWrite)?;
        let clean_rel = validate_skill_rel_path(rel_path)?;
        let new_bytes = u64::try_from(content.len()).unwrap_or(u64::MAX);
        if new_bytes > MAX_SKILL_FILE_BYTES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("File '{clean_rel}' exceeds the 1 MiB per-file limit."),
                "Keep skill files under 1 MiB.",
            ));
        }

        let key = sanitize_skill_lookup_key(id_or_slug)?;
        let skills_root = self.ensure_skills_root()?;
        let now = self.clock.now();

        let skill = {
            let conn = self.conn.lock();
            load_skill_summary_conn(&conn, &skills_root, &principal.workspace_id, &key)?
        };
        require_skill_write_permission(principal, &skill, false)?;

        let skill_dir = self.skill_folder_path(&skill.slug)?;
        fs::create_dir_all(&skill_dir).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed ensuring skill folder: {err}"),
                "Check data directory permissions.",
            )
        })?;
        set_dir_mode_0700(&skill_dir)?;

        let (cur_files, cur_bytes) = scan_skill_dir_stats(&skill_dir)?;
        let existing_target = skill_dir.join(&clean_rel);
        let (existing_size, existing_exec, is_new_file) =
            match fs::symlink_metadata(&existing_target) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(CaptainError::new(
                            ErrorCode::WorktreeEscape,
                            format!("Refusing to overwrite symlink '{clean_rel}'."),
                            "Skills must contain only regular files inside the skill root.",
                        ));
                    }
                    if meta.is_dir() {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!("Path '{clean_rel}' is an existing directory."),
                            "Provide a file path instead of a directory path.",
                        ));
                    }
                    (meta.len(), is_file_executable(&meta), false)
                }
                Err(_) => (0u64, false, true),
            };
        if is_new_file && usize::try_from(cur_files).unwrap_or(usize::MAX) >= MAX_SKILL_FILES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Skill already has the maximum of {MAX_SKILL_FILES} files."),
                "Delete unused files before adding more.",
            ));
        }
        let projected_bytes = cur_bytes
            .saturating_sub(existing_size)
            .saturating_add(new_bytes);
        if projected_bytes > MAX_SKILL_TOTAL_BYTES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Writing this file would exceed the 10 MiB skill folder size limit.",
                "Trim large files inside this skill.",
            ));
        }

        let target = resolve_writable_skill_file(&skill_dir, &clean_rel)?;
        let final_exec = executable.unwrap_or(existing_exec);
        fs::write(&target, content.as_bytes()).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed writing skill file '{clean_rel}': {err}"),
                "Check directory permissions for --data-dir.",
            )
        })?;
        set_skill_file_mode(&target, final_exec)?;

        let (file_count, total_bytes) = scan_skill_dir_stats(&skill_dir)?;
        let mut next_name = skill.name.clone();
        let mut next_desc = skill.description.clone();
        if clean_rel == "SKILL.md" {
            let parsed = parse_skill_md_frontmatter(&skill.slug, content);
            next_name = parsed.name;
            next_desc = parsed.description;
        }

        let updated_skill = {
            let mut conn = self.conn.lock();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sql_err)?;
            verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
            tx.execute(
                "UPDATE skills SET name = ?1, description = ?2, file_count = ?3, total_bytes = ?4, updated_at = ?5 WHERE workspace_id = ?6 AND id = ?7",
                params![
                    next_name,
                    next_desc,
                    i64::from(file_count),
                    i64::try_from(total_bytes).unwrap_or(i64::MAX),
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    skill.id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
            insert_event_tx(
                &tx,
                &principal.workspace_id,
                None,
                None,
                principal.actor_type,
                &principal.actor_id,
                "skill.updated",
                &format!("Updated file '{clean_rel}' in skill '{}'", skill.slug),
                now,
            )?;
            insert_audit_tx(
                &tx,
                &principal.workspace_id,
                principal.actor_type,
                &principal.actor_id,
                "skill.write_file",
                skill.id.as_str(),
                &format!(
                    "wrote {clean_rel} ({new_bytes} bytes, executable={final_exec}) in skill {}",
                    skill.slug
                ),
                now,
            )?;
            tx.commit().map_err(map_sql_err)?;
            load_skill_summary_conn(
                &conn,
                &skills_root,
                &principal.workspace_id,
                skill.id.as_str(),
            )?
        };

        let file_content = SkillFileContent {
            skill_id: updated_skill.id.clone(),
            slug: updated_skill.slug.clone(),
            path: clean_rel,
            content: content.to_string(),
            size_bytes: new_bytes,
            executable: final_exec,
            is_binary: false,
            updated_at: now,
        };
        Ok((updated_skill, file_content))
    }

    pub fn delete_skill_file(
        &self,
        principal: &Principal,
        id_or_slug: &str,
        rel_path: &str,
    ) -> Result<SkillSummary, CaptainError> {
        principal.require_scope(Scope::WorkspaceWrite)?;
        let clean_rel = validate_skill_rel_path(rel_path)?;
        let key = sanitize_skill_lookup_key(id_or_slug)?;
        let skills_root = self.skills_dir();
        let now = self.clock.now();

        let skill = {
            let conn = self.conn.lock();
            load_skill_summary_conn(&conn, &skills_root, &principal.workspace_id, &key)?
        };
        require_skill_write_permission(principal, &skill, false)?;

        let skill_dir = self.skill_folder_path(&skill.slug)?;
        let target = resolve_existing_skill_file(&skill_dir, &clean_rel)?;
        let meta = fs::symlink_metadata(&target).map_err(|err| {
            CaptainError::new(
                ErrorCode::NotFound,
                format!(
                    "File '{clean_rel}' not found in skill '{}': {err}",
                    skill.slug
                ),
                "Run `helmroom skill files <slug>` to see available files.",
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                format!("Refusing to delete symlink '{clean_rel}'."),
                "Skills must contain only regular files inside the skill root.",
            ));
        }
        if !meta.is_file() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Path '{clean_rel}' is not a regular file."),
                "Delete files by their relative file path.",
            ));
        }
        fs::remove_file(&target).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed deleting skill file '{clean_rel}': {err}"),
                "Check filesystem permissions for --data-dir.",
            )
        })?;
        prune_empty_parents(&skill_dir, target.parent());

        let (file_count, total_bytes) = scan_skill_dir_stats(&skill_dir)?;
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        tx.execute(
            "UPDATE skills SET file_count = ?1, total_bytes = ?2, updated_at = ?3 WHERE workspace_id = ?4 AND id = ?5",
            params![
                i64::from(file_count),
                i64::try_from(total_bytes).unwrap_or(i64::MAX),
                now.unix_secs(),
                principal.workspace_id.as_str(),
                skill.id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            None,
            None,
            principal.actor_type,
            &principal.actor_id,
            "skill.updated",
            &format!("Deleted file '{clean_rel}' from skill '{}'", skill.slug),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "skill.delete_file",
            skill.id.as_str(),
            &format!("deleted {clean_rel} from skill {}", skill.slug),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        load_skill_summary_conn(
            &conn,
            &skills_root,
            &principal.workspace_id,
            skill.id.as_str(),
        )
    }

    pub fn attach_skill(
        &self,
        principal: &Principal,
        id_or_slug: &str,
        scope: SkillAttachmentScope,
        target_id: Option<&str>,
    ) -> Result<(SkillSummary, SkillAttachment), CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        let key = sanitize_skill_lookup_key(id_or_slug)?;
        let skills_root = self.skills_dir();
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let skill = load_skill_summary_conn(&tx, &skills_root, &principal.workspace_id, &key)?;
        let (clean_target, event_mission_id, event_worker_id) =
            authorize_and_validate_attachment_target(&tx, principal, scope, target_id)?;

        let att_id = format!("ska-{}", &Uuid::new_v4().simple().to_string()[..8]);
        tx.execute(
            "INSERT OR IGNORE INTO skill_attachments (id, workspace_id, skill_id, scope, target_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                att_id,
                principal.workspace_id.as_str(),
                skill.id.as_str(),
                scope.as_str(),
                clean_target,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;

        if scope == SkillAttachmentScope::Global {
            tx.execute(
                "UPDATE skills SET default_global = 1, updated_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
                params![
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    skill.id.as_str()
                ],
            )
            .map_err(map_sql_err)?;
        }

        let attachment = tx
            .query_row(
                "SELECT id, workspace_id, skill_id, scope, target_id, created_at FROM skill_attachments WHERE workspace_id = ?1 AND skill_id = ?2 AND scope = ?3 AND target_id = ?4",
                params![
                    principal.workspace_id.as_str(),
                    skill.id.as_str(),
                    scope.as_str(),
                    clean_target,
                ],
                map_attachment_row,
            )
            .map_err(map_sql_err)??;

        let target_label = if clean_target.is_empty() {
            "global".to_string()
        } else {
            format!("{}:{clean_target}", scope.as_str())
        };
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            event_mission_id.as_ref(),
            event_worker_id.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "skill.attached",
            &format!("Attached skill '{}' to {target_label}", skill.slug),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "skill.attach",
            skill.id.as_str(),
            &format!("attached skill {} to {target_label}", skill.slug),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        let updated = load_skill_summary_conn(
            &conn,
            &skills_root,
            &principal.workspace_id,
            skill.id.as_str(),
        )?;
        Ok((updated, attachment))
    }

    pub fn detach_skill(
        &self,
        principal: &Principal,
        id_or_slug: &str,
        scope: SkillAttachmentScope,
        target_id: Option<&str>,
    ) -> Result<SkillSummary, CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        let key = sanitize_skill_lookup_key(id_or_slug)?;
        let skills_root = self.skills_dir();
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let skill = load_skill_summary_conn(&tx, &skills_root, &principal.workspace_id, &key)?;
        let (clean_target, event_mission_id, event_worker_id) =
            authorize_and_validate_attachment_target(&tx, principal, scope, target_id)?;

        tx.execute(
            "DELETE FROM skill_attachments WHERE workspace_id = ?1 AND skill_id = ?2 AND scope = ?3 AND target_id = ?4",
            params![
                principal.workspace_id.as_str(),
                skill.id.as_str(),
                scope.as_str(),
                clean_target,
            ],
        )
        .map_err(map_sql_err)?;

        if scope == SkillAttachmentScope::Global {
            tx.execute(
                "UPDATE skills SET default_global = 0, updated_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
                params![
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    skill.id.as_str()
                ],
            )
            .map_err(map_sql_err)?;
        }

        let target_label = if clean_target.is_empty() {
            "global".to_string()
        } else {
            format!("{}:{clean_target}", scope.as_str())
        };
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            event_mission_id.as_ref(),
            event_worker_id.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "skill.detached",
            &format!("Detached skill '{}' from {target_label}", skill.slug),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "skill.detach",
            skill.id.as_str(),
            &format!("detached skill {} from {target_label}", skill.slug),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        load_skill_summary_conn(
            &conn,
            &skills_root,
            &principal.workspace_id,
            skill.id.as_str(),
        )
    }

    pub fn list_skill_attachments(
        &self,
        principal: &Principal,
        id_or_slug: &str,
    ) -> Result<Vec<SkillAttachment>, CaptainError> {
        let skill = self.get_skill(principal, id_or_slug)?;
        Ok(skill.attachments)
    }

    pub fn resolve_skills_for_node(
        &self,
        workspace_id: &WorkspaceId,
        project_id: Option<&ProjectId>,
        mission_id: Option<&MissionId>,
        worker_id: Option<&WorkerId>,
    ) -> Result<Vec<AttachedSkillRef>, CaptainError> {
        let skills_root = self.skills_dir();
        let conn = self.read_conn();
        resolve_skills_for_node_conn(
            &conn,
            &skills_root,
            workspace_id,
            project_id,
            mission_id,
            worker_id,
        )
    }

    pub fn delete_skill(
        &self,
        principal: &Principal,
        id_or_slug: &str,
    ) -> Result<(SkillId, String), CaptainError> {
        principal.require_scope(Scope::WorkspaceWrite)?;
        let key = sanitize_skill_lookup_key(id_or_slug)?;
        let skills_root = self.skills_dir();
        let now = self.clock.now();

        let (skill_id, slug) = {
            let mut conn = self.conn.lock();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sql_err)?;
            verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
            let skill = load_skill_summary_conn(&tx, &skills_root, &principal.workspace_id, &key)?;
            require_skill_write_permission(principal, &skill, false)?;
            tx.execute(
                "DELETE FROM skills WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), skill.id.as_str()],
            )
            .map_err(map_sql_err)?;
            insert_event_tx(
                &tx,
                &principal.workspace_id,
                None,
                None,
                principal.actor_type,
                &principal.actor_id,
                "skill.deleted",
                &format!("Deleted skill '{}'", skill.slug),
                now,
            )?;
            insert_audit_tx(
                &tx,
                &principal.workspace_id,
                principal.actor_type,
                &principal.actor_id,
                "skill.delete",
                skill.id.as_str(),
                &format!("deleted skill {}", skill.slug),
                now,
            )?;
            tx.commit().map_err(map_sql_err)?;
            (skill.id, skill.slug)
        };

        safe_remove_skill_dir(&skills_root, &slug)?;
        Ok((skill_id, slug))
    }

    pub fn create_skill_proposal(
        &self,
        principal: &Principal,
        req: &CreateSkillProposalRequest,
    ) -> Result<SkillProposalSummary, CaptainError> {
        if !principal.scopes.contains(&Scope::WorkspaceWrite)
            && !principal.scopes.contains(&Scope::ChatSend)
        {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                format!(
                    "{} '{}' lacks permission to propose skill changes.",
                    principal.actor_type.as_str(),
                    principal.actor_id,
                ),
                "Authenticate as a Captain, crewmate, or signed-in human operator.",
            ));
        }

        let validated = validate_skill_proposal_request(req)?;
        let mission_id = req
            .mission_id
            .clone()
            .or_else(|| principal.mission_scope.clone());
        if let Some(ref mid) = mission_id {
            principal.require_mission_access(mid)?;
        }
        let worker_id = match principal.actor_type {
            ActorType::Worker => {
                if let Some(ref requested_wid) = req.worker_id
                    && principal.worker_scope.as_ref() != Some(requested_wid)
                {
                    return Err(CaptainError::new(
                        ErrorCode::Forbidden,
                        "Crewmate cannot file a skill proposal on behalf of another crewmate.",
                        "Omit worker_id or pass your own $HELMROOM_CREWMATE_ID.",
                    ));
                }
                principal.worker_scope.clone()
            }
            _ => req
                .worker_id
                .clone()
                .or_else(|| principal.worker_scope.clone()),
        };

        let proposal_id =
            SkillProposalId::parse(&format!("sp-{}", &Uuid::new_v4().simple().to_string()[..8]))?;
        let skills_root = self.skills_dir();
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        if let Some(ref mid) = mission_id {
            let mission_exists: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM missions WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), mid.as_str()],
                    |r| r.get(0),
                )
                .map_err(map_sql_err)?;
            if mission_exists == 0 {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Mission '{}' not found.", mid.as_str()),
                    "Pass a valid mission_id or omit --mission.",
                ));
            }
        }

        let (target_skill_id, final_slug, final_name, final_desc, final_global, final_files) =
            match validated.kind {
                SkillProposalKind::CreateSkill => {
                    let slug = validated.slug.ok_or_else(|| {
                        CaptainError::new(
                            ErrorCode::InvalidInput,
                            "Skill proposal requires a name or slug.",
                            "Provide `name` or `slug` when proposing a new skill.",
                        )
                    })?;
                    let mut files = validated.files;
                    let skill_md_text = files
                        .iter()
                        .find(|f| f.path == "SKILL.md" && !f.delete)
                        .and_then(|f| f.content.clone());
                    let md_body = if let Some(existing_md) = skill_md_text {
                        existing_md
                    } else {
                        let generated = default_skill_md_template(
                            &slug,
                            validated.name.as_deref().unwrap_or(&slug),
                            validated.description.as_deref().unwrap_or(""),
                        );
                        files.insert(
                            0,
                            SkillProposalFileChange {
                                path: "SKILL.md".to_string(),
                                content: Some(generated.clone()),
                                executable: false,
                                delete: false,
                            },
                        );
                        generated
                    };
                    let parsed = parse_skill_md_frontmatter(&slug, &md_body);
                    let name = validated.name.unwrap_or(parsed.name);
                    let desc = validated.description.unwrap_or(parsed.description);
                    let default_global = validated.default_global.unwrap_or(false);
                    (None, slug, name, desc, default_global, files)
                }
                SkillProposalKind::UpdateSkill => {
                    let target_key = validated.target_skill_key.ok_or_else(|| {
                        CaptainError::new(
                            ErrorCode::InvalidInput,
                            "Update skill proposal requires target_skill_id.",
                            "Pass an existing skill ID or slug.",
                        )
                    })?;
                    let target = load_skill_summary_conn(
                        &tx,
                        &skills_root,
                        &principal.workspace_id,
                        &target_key,
                    )?;
                    let parsed_md = validated
                        .files
                        .iter()
                        .find(|f| f.path == "SKILL.md" && !f.delete)
                        .and_then(|f| f.content.as_deref())
                        .map(|md| parse_skill_md_frontmatter(&target.slug, md));
                    let name = validated
                        .name
                        .or_else(|| parsed_md.as_ref().map(|p| p.name.clone()))
                        .unwrap_or_else(|| target.name.clone());
                    let desc = validated
                        .description
                        .or_else(|| parsed_md.map(|p| p.description))
                        .unwrap_or_else(|| target.description.clone());
                    let default_global = validated.default_global.unwrap_or(target.default_global);
                    (
                        Some(target.id),
                        target.slug,
                        name,
                        desc,
                        default_global,
                        validated.files,
                    )
                }
            };

        let files_json = serde_json::to_string(&final_files).map_err(map_proposal_json_err)?;
        tx.execute(
            "INSERT INTO skill_proposals (id, workspace_id, kind, target_skill_id, slug, name, description, default_global, files_json, rationale, proposed_by, mission_id, worker_id, status, reviewed_by, review_note, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'pending', NULL, '', ?14, ?14)",
            params![
                proposal_id.as_str(),
                principal.workspace_id.as_str(),
                validated.kind.as_str(),
                target_skill_id.as_ref().map(SkillId::as_str),
                final_slug,
                final_name,
                final_desc,
                i64::from(final_global),
                files_json,
                validated.rationale,
                principal.actor_id,
                mission_id.as_ref().map(MissionId::as_str),
                worker_id.as_ref().map(WorkerId::as_str),
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;

        if let Some(ref mid) = mission_id {
            let inbox_id = InboxId::parse(&format!(
                "inb-{}",
                &Uuid::new_v4().simple().to_string()[..8]
            ))?;
            let scope_tag = if final_global { "global " } else { "" };
            let rationale_suffix = if validated.rationale.is_empty() {
                String::new()
            } else {
                format!(" Rationale: {}", truncate_chars(&validated.rationale, 240))
            };
            let inbox_question = match validated.kind {
                SkillProposalKind::CreateSkill => format!(
                    "Skill proposal ({}): Create {scope_tag}skill '{}' ({}) with {} file(s).{rationale_suffix} Review in Skills > Proposals.",
                    proposal_id.as_str(),
                    final_name,
                    final_slug,
                    final_files.len(),
                ),
                SkillProposalKind::UpdateSkill => format!(
                    "Skill proposal ({}): Update skill '{}' ({}) ({} file change(s)).{rationale_suffix} Review in Skills > Proposals.",
                    proposal_id.as_str(),
                    final_name,
                    final_slug,
                    final_files.len(),
                ),
            };
            let clean_q = truncate_chars(&inbox_question, 4096);
            tx.execute(
                "INSERT INTO inbox_items (id, workspace_id, mission_id, worker_id, kind, question, status, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open', ?7)",
                params![
                    inbox_id.as_str(),
                    principal.workspace_id.as_str(),
                    mid.as_str(),
                    worker_id.as_ref().map(WorkerId::as_str),
                    InboxKind::ReviewDiff.as_str(),
                    clean_q,
                    now.unix_secs(),
                ],
            )
            .map_err(map_sql_err)?;
            insert_event_tx(
                &tx,
                &principal.workspace_id,
                Some(mid),
                worker_id.as_ref(),
                principal.actor_type,
                &principal.actor_id,
                "inbox.asked",
                &truncate_chars(&clean_q, 160),
                now,
            )?;
        }

        insert_event_tx(
            &tx,
            &principal.workspace_id,
            mission_id.as_ref(),
            worker_id.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "skill.proposal.created",
            &format!(
                "Proposed {} '{}' ({})",
                validated.kind.as_str(),
                final_name,
                final_slug
            ),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "skill.proposal.created",
            proposal_id.as_str(),
            &format!(
                "proposed {} for {} ({} files, global={final_global})",
                validated.kind.as_str(),
                final_slug,
                final_files.len()
            ),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        load_skill_proposal_conn(&conn, &principal.workspace_id, &proposal_id)
    }

    pub fn list_skill_proposals(
        &self,
        principal: &Principal,
        status_filter: Option<SkillProposalStatus>,
    ) -> Result<Vec<SkillProposalSummary>, CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        let conn = self.read_conn();
        let mut out = Vec::new();
        if let Some(status) = status_filter {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {SKILL_PROPOSAL_SELECT_COLS} FROM skill_proposals WHERE workspace_id = ?1 AND status = ?2 ORDER BY created_at DESC, id DESC"
                ))
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(
                    params![principal.workspace_id.as_str(), status.as_str()],
                    map_skill_proposal_row,
                )
                .map_err(map_sql_err)?;
            for row in rows {
                out.push(row.map_err(map_sql_err)??);
            }
        } else {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {SKILL_PROPOSAL_SELECT_COLS} FROM skill_proposals WHERE workspace_id = ?1 ORDER BY created_at DESC, id DESC"
                ))
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(
                    params![principal.workspace_id.as_str()],
                    map_skill_proposal_row,
                )
                .map_err(map_sql_err)?;
            for row in rows {
                out.push(row.map_err(map_sql_err)??);
            }
        }
        Ok(out)
    }

    pub fn approve_skill_proposal(
        &self,
        principal: &Principal,
        proposal_id: &str,
        note: Option<&str>,
    ) -> Result<(SkillProposalSummary, SkillSummary), CaptainError> {
        require_operator_or_system(
            principal,
            "Only a human operator may approve skill proposals.",
        )?;
        let pid = SkillProposalId::parse(proposal_id)?;
        let clean_note = match note.map(str::trim) {
            Some(raw) if !raw.is_empty() => {
                sanitize_user_text("review_note", raw, MAX_SKILL_PROPOSAL_REVIEW_NOTE_BYTES)?
            }
            _ => String::new(),
        };
        let skills_root = self.ensure_skills_root()?;
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let proposal = load_skill_proposal_conn(&tx, &principal.workspace_id, &pid)?;
        if proposal.status != SkillProposalStatus::Pending {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                format!(
                    "Skill proposal '{}' is already {}.",
                    pid.as_str(),
                    proposal.status.as_str()
                ),
                "Only pending skill proposals may be approved.",
            ));
        }

        let (applied_skill_id, applied_slug, created_new_dir) = match proposal.kind {
            SkillProposalKind::CreateSkill => {
                let final_slug = resolve_available_slug_tx(
                    &tx,
                    &skills_root,
                    &principal.workspace_id,
                    &proposal.slug,
                    true,
                )?;
                let skill_dir = skills_root.join(&final_slug);

                let mut staged_files: BTreeMap<String, (String, bool)> = BTreeMap::new();
                for change in &proposal.files {
                    if change.delete {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!(
                                "Cannot delete '{}' in a create_skill proposal.",
                                change.path
                            ),
                            "Reject this malformed proposal.",
                        ));
                    }
                    let rel = validate_skill_rel_path(&change.path)?;
                    let content = change.content.as_deref().ok_or_else(|| {
                        CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!("Proposed file '{rel}' is missing content."),
                            "Reject this malformed proposal.",
                        )
                    })?;
                    if u64::try_from(content.len()).unwrap_or(u64::MAX) > MAX_SKILL_FILE_BYTES {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            format!("Proposed file '{rel}' exceeds the 1 MiB per-file limit."),
                            "Keep skill files under 1 MiB.",
                        ));
                    }
                    staged_files.insert(rel, (content.to_string(), change.executable));
                }

                let skill_md_content = if let Some((md, _)) = staged_files.get("SKILL.md") {
                    md.clone()
                } else {
                    let generated = default_skill_md_template(
                        &final_slug,
                        &proposal.name,
                        &proposal.description,
                    );
                    staged_files.insert("SKILL.md".to_string(), (generated.clone(), false));
                    generated
                };

                if staged_files.len() > MAX_SKILL_FILES {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Skill exceeds the maximum of {MAX_SKILL_FILES} files."),
                        "Reduce the number of files in the proposal.",
                    ));
                }
                let total_staged_bytes: u64 = staged_files
                    .values()
                    .map(|(c, _)| u64::try_from(c.len()).unwrap_or(0))
                    .sum();
                if total_staged_bytes > MAX_SKILL_TOTAL_BYTES {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Skill exceeds the 10 MiB total size limit.",
                        "Reduce total file size in the proposal.",
                    ));
                }

                let parsed = parse_skill_md_frontmatter(&final_slug, &skill_md_content);
                let final_name = if proposal.name.trim().is_empty() {
                    parsed.name
                } else {
                    proposal.name.clone()
                };
                let final_desc = if proposal.description.trim().is_empty() {
                    parsed.description
                } else {
                    proposal.description.clone()
                };
                let new_skill_id = SkillId::parse(&format!(
                    "skl-{}",
                    &Uuid::new_v4().simple().to_string()[..8]
                ))?;

                if let Err(err) = write_staged_skill_dir(&skills_root, &skill_dir, &staged_files) {
                    let _ = safe_remove_skill_dir(&skills_root, &final_slug);
                    return Err(err);
                }
                let (file_count, total_bytes) = match scan_skill_dir_stats(&skill_dir) {
                    Ok(stats) => stats,
                    Err(err) => {
                        let _ = safe_remove_skill_dir(&skills_root, &final_slug);
                        return Err(err);
                    }
                };

                if let Err(err) = tx.execute(
                    "INSERT INTO skills (id, workspace_id, slug, name, description, default_global, source_path, file_count, total_bytes, created_by, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', ?7, ?8, ?9, ?10, ?10)",
                    params![
                        new_skill_id.as_str(),
                        principal.workspace_id.as_str(),
                        final_slug,
                        final_name,
                        final_desc,
                        i64::from(proposal.default_global),
                        i64::from(file_count),
                        i64::try_from(total_bytes).unwrap_or(i64::MAX),
                        principal.actor_id,
                        now.unix_secs(),
                    ],
                ) {
                    let _ = safe_remove_skill_dir(&skills_root, &final_slug);
                    return Err(map_sql_err(err));
                }

                if let Err(err) = insert_event_tx(
                    &tx,
                    &principal.workspace_id,
                    proposal.mission_id.as_ref(),
                    proposal.worker_id.as_ref(),
                    principal.actor_type,
                    &principal.actor_id,
                    "skill.created",
                    &format!(
                        "Created skill '{}' ({final_name}) from proposal {}",
                        final_slug,
                        pid.as_str()
                    ),
                    now,
                ) {
                    let _ = safe_remove_skill_dir(&skills_root, &final_slug);
                    return Err(err);
                }
                (new_skill_id, final_slug, true)
            }
            SkillProposalKind::UpdateSkill => {
                let target_lookup = proposal
                    .target_skill_id
                    .as_ref()
                    .map(SkillId::as_str)
                    .unwrap_or(proposal.slug.as_str());
                let target = load_skill_summary_conn(
                    &tx,
                    &skills_root,
                    &principal.workspace_id,
                    target_lookup,
                )?;
                let skill_dir = skills_root.join(&target.slug);
                fs::create_dir_all(&skill_dir).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed ensuring skill folder: {err}"),
                        "Check data directory permissions.",
                    )
                })?;
                set_dir_mode_0700(&skill_dir)?;
                verify_child_under_root(&skills_root, &skill_dir)?;

                let existing_files = list_skill_files_on_disk(&skill_dir)?;
                let mut projected: BTreeMap<String, u64> = existing_files
                    .into_iter()
                    .map(|f| (f.path, f.size_bytes))
                    .collect();

                let mut validated_ops: Vec<(String, Option<(String, bool)>)> =
                    Vec::with_capacity(proposal.files.len());
                for change in &proposal.files {
                    let clean_rel = validate_skill_rel_path(&change.path)?;
                    let candidate_path = skill_dir.join(&clean_rel);
                    if let Ok(meta) = fs::symlink_metadata(&candidate_path) {
                        if meta.file_type().is_symlink() {
                            return Err(CaptainError::new(
                                ErrorCode::WorktreeEscape,
                                format!("Refusing to mutate symlink '{clean_rel}'."),
                                "Remove symlinks from the skill folder.",
                            ));
                        }
                        if meta.is_dir() {
                            return Err(CaptainError::new(
                                ErrorCode::InvalidInput,
                                format!("Path '{clean_rel}' is an existing directory."),
                                "Use a regular file path.",
                            ));
                        }
                    }
                    if change.delete {
                        projected.remove(&clean_rel);
                        validated_ops.push((clean_rel, None));
                    } else {
                        let content = change.content.as_deref().ok_or_else(|| {
                            CaptainError::new(
                                ErrorCode::InvalidInput,
                                format!("Proposed file '{clean_rel}' is missing content."),
                                "Reject this malformed proposal.",
                            )
                        })?;
                        let bytes = u64::try_from(content.len()).unwrap_or(u64::MAX);
                        if bytes > MAX_SKILL_FILE_BYTES {
                            return Err(CaptainError::new(
                                ErrorCode::InvalidInput,
                                format!(
                                    "Proposed file '{clean_rel}' exceeds the 1 MiB per-file limit."
                                ),
                                "Keep skill files under 1 MiB.",
                            ));
                        }
                        projected.insert(clean_rel.clone(), bytes);
                        validated_ops
                            .push((clean_rel, Some((content.to_string(), change.executable))));
                    }
                }

                if projected.len() > MAX_SKILL_FILES {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!(
                            "Applying proposal would exceed the maximum of {MAX_SKILL_FILES} files."
                        ),
                        "Remove unused files before approving.",
                    ));
                }
                let projected_bytes: u64 = projected.values().copied().sum();
                if projected_bytes > MAX_SKILL_TOTAL_BYTES {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        "Applying proposal would exceed the 10 MiB skill folder size limit.",
                        "Trim large files inside this skill.",
                    ));
                }

                let mut updated_skill_md: Option<String> = None;
                for (clean_rel, op) in validated_ops {
                    match op {
                        Some((content, executable)) => {
                            let target_file = resolve_writable_skill_file(&skill_dir, &clean_rel)?;
                            fs::write(&target_file, content.as_bytes()).map_err(|err| {
                                CaptainError::new(
                                    ErrorCode::Internal,
                                    format!("Failed writing '{clean_rel}': {err}"),
                                    "Check filesystem permissions for --data-dir.",
                                )
                            })?;
                            set_skill_file_mode(&target_file, executable)?;
                            if clean_rel == "SKILL.md" {
                                updated_skill_md = Some(content);
                            }
                        }
                        None => {
                            if let Ok(existing_file) =
                                resolve_existing_skill_file(&skill_dir, &clean_rel)
                            {
                                let meta = fs::symlink_metadata(&existing_file).map_err(|err| {
                                    CaptainError::new(
                                        ErrorCode::Internal,
                                        format!("Failed inspecting '{clean_rel}': {err}"),
                                        "Check filesystem permissions.",
                                    )
                                })?;
                                if meta.file_type().is_symlink() {
                                    return Err(CaptainError::new(
                                        ErrorCode::WorktreeEscape,
                                        format!("Refusing to delete symlink '{clean_rel}'."),
                                        "Skills must contain only regular files.",
                                    ));
                                }
                                if meta.is_file() {
                                    fs::remove_file(&existing_file).map_err(|err| {
                                        CaptainError::new(
                                            ErrorCode::Internal,
                                            format!("Failed deleting '{clean_rel}': {err}"),
                                            "Check filesystem permissions.",
                                        )
                                    })?;
                                    prune_empty_parents(&skill_dir, existing_file.parent());
                                }
                            }
                        }
                    }
                }

                let (file_count, total_bytes) = scan_skill_dir_stats(&skill_dir)?;
                let parsed_md = updated_skill_md
                    .as_deref()
                    .map(|md| parse_skill_md_frontmatter(&target.slug, md));

                let next_name = if !proposal.name.trim().is_empty() && proposal.name != target.name
                {
                    proposal.name.clone()
                } else if let Some(ref parsed) = parsed_md {
                    parsed.name.clone()
                } else {
                    target.name.clone()
                };
                let next_desc = if proposal.description != target.description {
                    proposal.description.clone()
                } else if let Some(parsed) = parsed_md {
                    parsed.description
                } else {
                    target.description.clone()
                };
                let next_global = proposal.default_global;

                tx.execute(
                    "UPDATE skills SET name = ?1, description = ?2, default_global = ?3, file_count = ?4, total_bytes = ?5, updated_at = ?6 WHERE workspace_id = ?7 AND id = ?8",
                    params![
                        next_name,
                        next_desc,
                        i64::from(next_global),
                        i64::from(file_count),
                        i64::try_from(total_bytes).unwrap_or(i64::MAX),
                        now.unix_secs(),
                        principal.workspace_id.as_str(),
                        target.id.as_str(),
                    ],
                )
                .map_err(map_sql_err)?;

                if target.default_global && !next_global {
                    tx.execute(
                        "DELETE FROM skill_attachments WHERE workspace_id = ?1 AND skill_id = ?2 AND scope = 'global'",
                        params![principal.workspace_id.as_str(), target.id.as_str()],
                    )
                    .map_err(map_sql_err)?;
                }

                insert_event_tx(
                    &tx,
                    &principal.workspace_id,
                    proposal.mission_id.as_ref(),
                    proposal.worker_id.as_ref(),
                    principal.actor_type,
                    &principal.actor_id,
                    "skill.updated",
                    &format!(
                        "Updated skill '{}' ({next_name}) from proposal {}",
                        target.slug,
                        pid.as_str()
                    ),
                    now,
                )?;
                (target.id, target.slug, false)
            }
        };

        let finalize_res: Result<(), CaptainError> = (|| {
            tx.execute(
                "UPDATE skill_proposals SET status = 'approved', target_skill_id = ?1, slug = ?2, reviewed_by = ?3, review_note = ?4, updated_at = ?5 WHERE workspace_id = ?6 AND id = ?7",
                params![
                    applied_skill_id.as_str(),
                    applied_slug,
                    principal.actor_id,
                    clean_note,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    pid.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
            insert_event_tx(
                &tx,
                &principal.workspace_id,
                proposal.mission_id.as_ref(),
                proposal.worker_id.as_ref(),
                principal.actor_type,
                &principal.actor_id,
                "skill.proposal.approved",
                &format!("Approved skill proposal {} ({applied_slug})", pid.as_str()),
                now,
            )?;
            insert_audit_tx(
                &tx,
                &principal.workspace_id,
                principal.actor_type,
                &principal.actor_id,
                "skill.proposal.approved",
                pid.as_str(),
                &format!(
                    "approved {} proposal by {} -> skill {} ({applied_slug})",
                    proposal.kind.as_str(),
                    proposal.proposed_by,
                    applied_skill_id.as_str()
                ),
                now,
            )?;
            Ok(())
        })();
        if let Err(err) = finalize_res {
            if created_new_dir {
                let _ = safe_remove_skill_dir(&skills_root, &applied_slug);
            }
            return Err(err);
        }
        if let Err(err) = tx.commit().map_err(map_sql_err) {
            if created_new_dir {
                let _ = safe_remove_skill_dir(&skills_root, &applied_slug);
            }
            return Err(err);
        }

        let updated_proposal = load_skill_proposal_conn(&conn, &principal.workspace_id, &pid)?;
        let updated_skill = load_skill_summary_conn(
            &conn,
            &skills_root,
            &principal.workspace_id,
            applied_skill_id.as_str(),
        )?;
        Ok((updated_proposal, updated_skill))
    }

    pub fn reject_skill_proposal(
        &self,
        principal: &Principal,
        proposal_id: &str,
        note: Option<&str>,
    ) -> Result<SkillProposalSummary, CaptainError> {
        require_operator_or_system(
            principal,
            "Only a human operator may reject skill proposals.",
        )?;
        let pid = SkillProposalId::parse(proposal_id)?;
        let clean_note = match note.map(str::trim) {
            Some(raw) if !raw.is_empty() => {
                sanitize_user_text("review_note", raw, MAX_SKILL_PROPOSAL_REVIEW_NOTE_BYTES)?
            }
            _ => String::new(),
        };
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let proposal = load_skill_proposal_conn(&tx, &principal.workspace_id, &pid)?;
        if proposal.status != SkillProposalStatus::Pending {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                format!(
                    "Skill proposal '{}' is already {}.",
                    pid.as_str(),
                    proposal.status.as_str()
                ),
                "Only pending skill proposals may be rejected.",
            ));
        }

        tx.execute(
            "UPDATE skill_proposals SET status = 'rejected', reviewed_by = ?1, review_note = ?2, updated_at = ?3 WHERE workspace_id = ?4 AND id = ?5",
            params![
                principal.actor_id,
                clean_note,
                now.unix_secs(),
                principal.workspace_id.as_str(),
                pid.as_str(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            proposal.mission_id.as_ref(),
            proposal.worker_id.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "skill.proposal.rejected",
            &format!(
                "Rejected skill proposal {} ({})",
                pid.as_str(),
                proposal.slug
            ),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "skill.proposal.rejected",
            pid.as_str(),
            &format!(
                "rejected {} proposal by {} for {}",
                proposal.kind.as_str(),
                proposal.proposed_by,
                proposal.slug
            ),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        load_skill_proposal_conn(&conn, &principal.workspace_id, &pid)
    }
}

fn resolve_available_slug_tx(
    conn: &Connection,
    skills_root: &Path,
    workspace_id: &WorkspaceId,
    base_slug: &str,
    auto_disambiguate: bool,
) -> Result<String, CaptainError> {
    let clean_base = validate_skill_slug(base_slug)?;
    if !slug_is_taken_tx(conn, skills_root, workspace_id, &clean_base)? {
        return Ok(clean_base);
    }
    if !auto_disambiguate {
        return Err(CaptainError::new(
            ErrorCode::Conflict,
            format!("Skill with slug '{clean_base}' already exists."),
            "Choose a different slug or edit the existing skill.",
        ));
    }
    for suffix in 2..=MAX_SLUG_DISAMBIGUATION_SUFFIX {
        let candidate = disambiguate_skill_slug(&clean_base, suffix)?;
        if !slug_is_taken_tx(conn, skills_root, workspace_id, &candidate)? {
            return Ok(candidate);
        }
    }
    Err(CaptainError::new(
        ErrorCode::Conflict,
        format!("Could not find an available slug derived from '{clean_base}'."),
        "Pass an explicit unique slug.",
    ))
}

fn slug_is_taken_tx(
    conn: &Connection,
    skills_root: &Path,
    workspace_id: &WorkspaceId,
    slug: &str,
) -> Result<bool, CaptainError> {
    let exists: Option<String> = conn
        .query_row(
            "SELECT id FROM skills WHERE workspace_id = ?1 AND slug = ?2",
            params![workspace_id.as_str(), slug],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;
    if exists.is_some() {
        return Ok(true);
    }
    Ok(skills_root.join(slug).exists())
}

fn load_skill_proposal_conn(
    conn: &Connection,
    workspace_id: &WorkspaceId,
    proposal_id: &SkillProposalId,
) -> Result<SkillProposalSummary, CaptainError> {
    conn.query_row(
        &format!(
            "SELECT {SKILL_PROPOSAL_SELECT_COLS} FROM skill_proposals WHERE workspace_id = ?1 AND id = ?2"
        ),
        params![workspace_id.as_str(), proposal_id.as_str()],
        map_skill_proposal_row,
    )
    .optional()
    .map_err(map_sql_err)?
    .transpose()?
    .ok_or_else(|| {
        CaptainError::new(
            ErrorCode::NotFound,
            format!("Skill proposal '{}' not found.", proposal_id.as_str()),
            "Run `helmroom skill proposals` to inspect available proposals.",
        )
    })
}

fn map_skill_proposal_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<SkillProposalSummary, CaptainError>> {
    let id_raw: String = r.get(0)?;
    let ws_raw: String = r.get(1)?;
    let kind_raw: String = r.get(2)?;
    let target_raw: Option<String> = r.get(3)?;
    let slug: String = r.get(4)?;
    let name: String = r.get(5)?;
    let description: String = r.get(6)?;
    let default_global: i64 = r.get(7)?;
    let files_json: String = r.get(8)?;
    let rationale: String = r.get(9)?;
    let proposed_by: String = r.get(10)?;
    let mission_raw: Option<String> = r.get(11)?;
    let worker_raw: Option<String> = r.get(12)?;
    let status_raw: String = r.get(13)?;
    let reviewed_by: Option<String> = r.get(14)?;
    let review_note: String = r.get(15)?;
    let created_at: i64 = r.get(16)?;
    let updated_at: i64 = r.get(17)?;

    Ok((|| {
        let files: Vec<SkillProposalFileChange> =
            serde_json::from_str(&files_json).map_err(map_proposal_json_err)?;
        let target_skill_id = target_raw
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(SkillId::parse)
            .transpose()?;
        let mission_id = mission_raw
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(MissionId::parse)
            .transpose()?;
        let worker_id = worker_raw
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(WorkerId::parse)
            .transpose()?;
        Ok(SkillProposalSummary {
            id: SkillProposalId::parse(&id_raw)?,
            workspace_id: WorkspaceId::parse(&ws_raw)?,
            kind: SkillProposalKind::parse(&kind_raw)?,
            target_skill_id,
            slug,
            name,
            description,
            default_global: default_global != 0,
            files,
            rationale,
            proposed_by,
            mission_id,
            worker_id,
            status: SkillProposalStatus::parse(&status_raw)?,
            reviewed_by,
            review_note,
            created_at: Timestamp::from_unix_secs(created_at),
            updated_at: Timestamp::from_unix_secs(updated_at),
        })
    })())
}

fn map_proposal_json_err(err: impl std::fmt::Display) -> CaptainError {
    CaptainError::new(
        ErrorCode::Internal,
        format!("Skill proposal JSON error: {err}"),
        "Inspect the skill_proposals table or retry the request.",
    )
}

fn is_operator_or_system(principal: &Principal) -> bool {
    matches!(
        principal.actor_type,
        ActorType::Operator | ActorType::System
    )
}

fn require_operator_or_system(principal: &Principal, msg: &str) -> Result<(), CaptainError> {
    if is_operator_or_system(principal) {
        Ok(())
    } else {
        Err(CaptainError::new(
            ErrorCode::Forbidden,
            msg,
            "Perform this action as a signed-in human operator.",
        ))
    }
}

fn require_skill_write_permission(
    principal: &Principal,
    skill: &SkillSummary,
    setting_global: bool,
) -> Result<(), CaptainError> {
    if is_operator_or_system(principal) {
        return Ok(());
    }
    if setting_global || skill.default_global {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            "Only a human operator may modify or delete global skills.",
            "Edit or delete global skills as a signed-in human operator.",
        ));
    }
    let has_shared_scope = skill.attachments.iter().any(|att| {
        matches!(
            att.scope,
            SkillAttachmentScope::Global | SkillAttachmentScope::Project
        )
    });
    if has_shared_scope || skill.created_by != principal.actor_id {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            format!(
                "{} '{}' lacks permission to modify skill '{}'.",
                principal.actor_type.as_str(),
                principal.actor_id,
                skill.slug
            ),
            "Scoped agents may read and attach existing skills, or edit only non-global skills they created.",
        ));
    }
    Ok(())
}

fn authorize_and_validate_attachment_target(
    conn: &Connection,
    principal: &Principal,
    scope: SkillAttachmentScope,
    target_id: Option<&str>,
) -> Result<(String, Option<MissionId>, Option<WorkerId>), CaptainError> {
    let raw_target = target_id.map(str::trim).unwrap_or("");
    match scope {
        SkillAttachmentScope::Global => {
            require_operator_or_system(
                principal,
                "Only a human operator may attach or detach global skills.",
            )?;
            if !raw_target.is_empty() {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Global skill attachments do not accept a target_id.",
                    "Omit target_id when attaching or detaching with scope 'global'.",
                ));
            }
            Ok((String::new(), None, None))
        }
        SkillAttachmentScope::Project => {
            require_operator_or_system(
                principal,
                "Only a human operator may attach or detach project-level skills.",
            )?;
            let pid = ProjectId::parse(raw_target)?;
            let exists: Option<String> = conn
                .query_row(
                    "SELECT id FROM projects WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), pid.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            if exists.is_none() {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Project '{}' not found.", pid.as_str()),
                    "Run `helmroom` or inspect Projects in Settings to find a valid project ID.",
                ));
            }
            Ok((pid.as_str().to_string(), None, None))
        }
        SkillAttachmentScope::Mission => {
            let mid = MissionId::parse(raw_target)?;
            principal.require_mission_access(&mid)?;
            let exists: Option<String> = conn
                .query_row(
                    "SELECT id FROM missions WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), mid.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            if exists.is_none() {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Mission '{}' not found.", mid.as_str()),
                    "Run `helmroom mission list` to find a valid mission ID.",
                ));
            }
            Ok((mid.as_str().to_string(), Some(mid), None))
        }
        SkillAttachmentScope::Worker => {
            let wid = WorkerId::parse(raw_target)?;
            let row: Option<(String, Option<String>)> = conn
                .query_row(
                    "SELECT mission_id, parent_worker_id FROM workers WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), wid.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(map_sql_err)?;
            let Some((mid_raw, mut cur_parent)) = row else {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Crewmate '{}' not found.", wid.as_str()),
                    "Run `helmroom crewmate list` to find a valid crewmate ID.",
                ));
            };
            let mid = MissionId::parse(&mid_raw)?;
            principal.require_mission_access(&mid)?;

            if principal.actor_type == ActorType::Worker {
                let Some(own_worker) = &principal.worker_scope else {
                    return Err(CaptainError::new(
                        ErrorCode::Forbidden,
                        "Crewmate token lacks worker_scope binding.",
                        "Use a properly scoped crewmate token.",
                    ));
                };
                let mut allowed = own_worker == &wid;
                let mut hops = 0usize;
                while !allowed && let Some(ref pid_str) = cur_parent {
                    hops += 1;
                    if hops > 64 {
                        break;
                    }
                    if pid_str == own_worker.as_str() {
                        allowed = true;
                        break;
                    }
                    cur_parent = conn
                        .query_row(
                            "SELECT parent_worker_id FROM workers WHERE workspace_id = ?1 AND id = ?2",
                            params![principal.workspace_id.as_str(), pid_str],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(map_sql_err)?
                        .flatten();
                }
                if !allowed {
                    return Err(CaptainError::new(
                        ErrorCode::Forbidden,
                        format!(
                            "Crewmate '{}' may only attach/detach skills on itself or its own descendants.",
                            own_worker.as_str()
                        ),
                        "Attach skills to your own crewmate ID or a descendant crewmate.",
                    ));
                }
            }
            Ok((wid.as_str().to_string(), Some(mid), Some(wid)))
        }
    }
}

fn resolve_skills_for_node_conn(
    conn: &Connection,
    skills_root: &Path,
    workspace_id: &WorkspaceId,
    project_id: Option<&ProjectId>,
    mission_id: Option<&MissionId>,
    worker_id: Option<&WorkerId>,
) -> Result<Vec<AttachedSkillRef>, CaptainError> {
    let proj_str = project_id.map_or("", ProjectId::as_str);
    let miss_str = mission_id.map_or("", MissionId::as_str);
    let work_str = worker_id.map_or("", WorkerId::as_str);

    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT s.id, s.slug, s.name, s.description \
             FROM skills s \
             LEFT JOIN skill_attachments a \
               ON a.workspace_id = s.workspace_id AND a.skill_id = s.id \
             WHERE s.workspace_id = ?1 \
               AND ( \
                 s.default_global = 1 \
                 OR (a.scope = 'global') \
                 OR (?2 <> '' AND a.scope = 'project' AND a.target_id = ?2) \
                 OR (?3 <> '' AND a.scope = 'mission' AND a.target_id = ?3) \
                 OR (?4 <> '' AND a.scope = 'worker' AND a.target_id = ?4) \
               ) \
             ORDER BY s.slug ASC",
        )
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map(
            params![workspace_id.as_str(), proj_str, miss_str, work_str],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .map_err(map_sql_err)?;

    let mut out = Vec::new();
    for row in rows {
        let (id_raw, slug, name, description) = row.map_err(map_sql_err)?;
        let folder = skills_root.join(&slug);
        let skill_md_path = folder.join("SKILL.md");
        out.push(AttachedSkillRef {
            id: SkillId::parse(&id_raw)?,
            slug,
            name,
            description,
            disk_path: folder.display().to_string(),
            skill_md_path: skill_md_path.display().to_string(),
        });
    }
    Ok(out)
}

fn load_skill_summary_conn(
    conn: &Connection,
    skills_root: &Path,
    workspace_id: &WorkspaceId,
    id_or_slug: &str,
) -> Result<SkillSummary, CaptainError> {
    let mut skill = conn
        .query_row(
            &format!(
                "SELECT {SKILL_SELECT_COLS} FROM skills WHERE workspace_id = ?1 AND (id = ?2 OR slug = ?2)"
            ),
            params![workspace_id.as_str(), id_or_slug],
            map_skill_row,
        )
        .optional()
        .map_err(map_sql_err)?
        .transpose()?
        .ok_or_else(|| {
            CaptainError::new(
                ErrorCode::NotFound,
                format!("Skill '{id_or_slug}' not found."),
                "Run `helmroom skill list` to inspect available skills.",
            )
        })?;
    skill.disk_path = skills_root.join(&skill.slug).display().to_string();
    skill.attachments = load_skill_attachments_conn(conn, workspace_id, &skill.id)?;
    let pulls = load_skill_pulls_conn(conn, workspace_id, &skill.id)?;
    apply_skill_pulls(&mut skill, pulls);
    Ok(skill)
}

fn apply_skill_pulls(skill: &mut SkillSummary, pulls: Vec<SkillPullRecord>) {
    let mut total = 0u64;
    let mut latest: Option<Timestamp> = None;
    for rec in &pulls {
        total = total.saturating_add(rec.pull_count);
        latest = Some(match latest {
            Some(cur) if cur.unix_secs() >= rec.last_pulled_at.unix_secs() => cur,
            _ => rec.last_pulled_at,
        });
    }
    skill.pull_count = total;
    skill.last_pulled_at = latest;
    skill.pulls = pulls;
}

fn load_workspace_pulls_conn(
    conn: &Connection,
    workspace_id: &WorkspaceId,
) -> Result<BTreeMap<String, Vec<SkillPullRecord>>, CaptainError> {
    let mut stmt = conn
        .prepare(
            "SELECT skill_id, mission_id, worker_id, pull_count, last_pulled_at \
             FROM skill_pulls \
             WHERE workspace_id = ?1 \
             ORDER BY last_pulled_at DESC, pull_count DESC",
        )
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map(params![workspace_id.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })
        .map_err(map_sql_err)?;
    let mut by_skill: BTreeMap<String, Vec<SkillPullRecord>> = BTreeMap::new();
    for row in rows {
        let (skill_id, mission_raw, worker_raw, count_raw, pulled_at_raw) =
            row.map_err(map_sql_err)?;
        let mission_id = MissionId::parse(&mission_raw)?;
        let worker_id = if worker_raw.trim().is_empty() {
            None
        } else {
            Some(WorkerId::parse(&worker_raw)?)
        };
        by_skill.entry(skill_id).or_default().push(SkillPullRecord {
            mission_id,
            worker_id,
            pull_count: u64::try_from(count_raw.max(0)).unwrap_or(0),
            last_pulled_at: Timestamp::from_unix_secs(pulled_at_raw),
        });
    }
    Ok(by_skill)
}

fn load_skill_pulls_conn(
    conn: &Connection,
    workspace_id: &WorkspaceId,
    skill_id: &SkillId,
) -> Result<Vec<SkillPullRecord>, CaptainError> {
    let mut stmt = conn
        .prepare(
            "SELECT mission_id, worker_id, pull_count, last_pulled_at \
             FROM skill_pulls \
             WHERE workspace_id = ?1 AND skill_id = ?2 \
             ORDER BY last_pulled_at DESC, pull_count DESC",
        )
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map(params![workspace_id.as_str(), skill_id.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(map_sql_err)?;
    let mut out = Vec::new();
    for row in rows {
        let (mission_raw, worker_raw, count_raw, pulled_at_raw) = row.map_err(map_sql_err)?;
        let mission_id = MissionId::parse(&mission_raw)?;
        let worker_id = if worker_raw.trim().is_empty() {
            None
        } else {
            Some(WorkerId::parse(&worker_raw)?)
        };
        out.push(SkillPullRecord {
            mission_id,
            worker_id,
            pull_count: u64::try_from(count_raw.max(0)).unwrap_or(0),
            last_pulled_at: Timestamp::from_unix_secs(pulled_at_raw),
        });
    }
    Ok(out)
}

fn load_workspace_attachments_conn(
    conn: &Connection,
    workspace_id: &WorkspaceId,
) -> Result<BTreeMap<String, Vec<SkillAttachment>>, CaptainError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, workspace_id, skill_id, scope, target_id, created_at FROM skill_attachments WHERE workspace_id = ?1 ORDER BY scope ASC, target_id ASC",
        )
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map(params![workspace_id.as_str()], map_attachment_row)
        .map_err(map_sql_err)?;
    let mut by_skill: BTreeMap<String, Vec<SkillAttachment>> = BTreeMap::new();
    for row in rows {
        let att = row.map_err(map_sql_err)??;
        by_skill
            .entry(att.skill_id.as_str().to_string())
            .or_default()
            .push(att);
    }
    Ok(by_skill)
}

fn load_skill_attachments_conn(
    conn: &Connection,
    workspace_id: &WorkspaceId,
    skill_id: &SkillId,
) -> Result<Vec<SkillAttachment>, CaptainError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, workspace_id, skill_id, scope, target_id, created_at FROM skill_attachments WHERE workspace_id = ?1 AND skill_id = ?2 ORDER BY scope ASC, target_id ASC",
        )
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map(
            params![workspace_id.as_str(), skill_id.as_str()],
            map_attachment_row,
        )
        .map_err(map_sql_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(map_sql_err)??);
    }
    Ok(out)
}

fn map_skill_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<SkillSummary, CaptainError>> {
    let id_raw: String = r.get(0)?;
    let ws_raw: String = r.get(1)?;
    let slug: String = r.get(2)?;
    let name: String = r.get(3)?;
    let description: String = r.get(4)?;
    let default_global: i64 = r.get(5)?;
    let source_path: String = r.get(6)?;
    let file_count: i64 = r.get(7)?;
    let total_bytes: i64 = r.get(8)?;
    let created_by: String = r.get(9)?;
    let created_at: i64 = r.get(10)?;
    let updated_at: i64 = r.get(11)?;

    Ok((|| {
        Ok(SkillSummary {
            id: SkillId::parse(&id_raw)?,
            workspace_id: WorkspaceId::parse(&ws_raw)?,
            slug,
            name,
            description,
            default_global: default_global != 0,
            source_path,
            disk_path: String::new(),
            file_count: u32::try_from(file_count.max(0)).unwrap_or(0),
            total_bytes: u64::try_from(total_bytes.max(0)).unwrap_or(0),
            created_by,
            created_at: Timestamp::from_unix_secs(created_at),
            updated_at: Timestamp::from_unix_secs(updated_at),
            attachments: Vec::new(),
            pull_count: 0,
            last_pulled_at: None,
            pulls: Vec::new(),
        })
    })())
}

fn map_attachment_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<SkillAttachment, CaptainError>> {
    let id: String = r.get(0)?;
    let ws_raw: String = r.get(1)?;
    let skill_raw: String = r.get(2)?;
    let scope_raw: String = r.get(3)?;
    let target_id: String = r.get(4)?;
    let created_at: i64 = r.get(5)?;
    Ok((|| {
        Ok(SkillAttachment {
            id,
            workspace_id: WorkspaceId::parse(&ws_raw)?,
            skill_id: SkillId::parse(&skill_raw)?,
            scope: SkillAttachmentScope::parse(&scope_raw)?,
            target_id,
            created_at: Timestamp::from_unix_secs(created_at),
        })
    })())
}

fn sanitize_skill_lookup_key(raw: &str) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Skill identifier must be 1..=64 characters.",
            "Pass a skill slug (e.g. `rust-qa`) or skill ID (e.g. `skl-1a2b3c4d`).",
        ));
    }
    if trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            "Skill identifier contains disallowed path characters.",
            "Pass a plain skill slug or skill ID.",
        ));
    }
    Ok(trimmed.to_string())
}

fn expand_tilde_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    if raw == "~"
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home);
    }
    PathBuf::from(raw)
}

fn is_ignored_skill_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | "node_modules" | "__pycache__" | ".venv" | "target" | ".DS_Store"
    )
}

struct CollectedImportFile {
    rel_path: String,
    bytes: Vec<u8>,
    executable: bool,
}

fn collect_import_files(canon_src: &Path) -> Result<Vec<CollectedImportFile>, CaptainError> {
    let mut collected = Vec::new();
    let mut total_bytes = 0u64;
    let mut stack: Vec<(PathBuf, Vec<String>)> = vec![(canon_src.to_path_buf(), Vec::new())];

    while let Some((dir_path, rel_parts)) = stack.pop() {
        if rel_parts.len() > MAX_SKILL_REL_PATH_DEPTH {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Imported skill folder exceeds maximum directory depth of {MAX_SKILL_REL_PATH_DEPTH}."
                ),
                "Flatten deeply nested folders before importing.",
            ));
        }
        let entries = fs::read_dir(&dir_path).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed reading directory '{}': {err}", dir_path.display()),
                "Check read permissions on the source skill folder.",
            )
        })?;
        for entry_res in entries {
            let entry = entry_res.map_err(|err| {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed reading directory entry: {err}"),
                    "Check read permissions on the source skill folder.",
                )
            })?;
            let os_name = entry.file_name();
            let Some(name) = os_name.to_str() else {
                continue;
            };
            if is_ignored_skill_dir(name) {
                continue;
            }
            let entry_path = entry.path();
            let sym_meta = fs::symlink_metadata(&entry_path).map_err(|err| {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed inspecting '{}': {err}", entry_path.display()),
                    "Verify permissions on the source skill folder.",
                )
            })?;
            if sym_meta.file_type().is_symlink() {
                let target_canon = fs::canonicalize(&entry_path).map_err(|_| {
                    CaptainError::new(
                        ErrorCode::WorktreeEscape,
                        format!(
                            "Symlink '{}' inside imported skill could not be safely resolved.",
                            entry_path.display()
                        ),
                        "Remove dangling or external symlinks from the skill folder before importing.",
                    )
                })?;
                if !target_canon.starts_with(canon_src) {
                    return Err(CaptainError::new(
                        ErrorCode::WorktreeEscape,
                        format!(
                            "Refusing to import symlink '{}' escaping skill directory.",
                            entry_path.display()
                        ),
                        "Remove symlinks pointing outside the skill folder before importing.",
                    ));
                }
                continue;
            }

            let mut next_parts = rel_parts.clone();
            next_parts.push(name.to_string());
            let joined_rel = next_parts.join("/");

            if sym_meta.is_dir() {
                if next_parts.len() > MAX_SKILL_REL_PATH_DEPTH {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!(
                            "Imported skill folder exceeds maximum depth of {MAX_SKILL_REL_PATH_DEPTH}."
                        ),
                        "Flatten deeply nested folders before importing.",
                    ));
                }
                stack.push((entry_path, next_parts));
                continue;
            }

            if !sym_meta.is_file() {
                continue;
            }

            let clean_rel = validate_skill_rel_path(&joined_rel)?;
            if collected.len() >= MAX_SKILL_FILES {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Imported skill exceeds the maximum of {MAX_SKILL_FILES} files."),
                    "Trim unnecessary files from the skill folder before importing.",
                ));
            }
            let file_len = sym_meta.len();
            if file_len > MAX_SKILL_FILE_BYTES {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("File '{clean_rel}' exceeds the 1 MiB per-file limit."),
                    "Keep individual skill files under 1 MiB.",
                ));
            }
            total_bytes = total_bytes.saturating_add(file_len);
            if total_bytes > MAX_SKILL_TOTAL_BYTES {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Imported skill exceeds the 10 MiB total size limit.",
                    "Remove large artifacts before importing.",
                ));
            }
            let bytes = fs::read(&entry_path).map_err(|err| {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed reading '{}': {err}", entry_path.display()),
                    "Verify read permissions on the source skill folder.",
                )
            })?;
            let executable = is_file_executable(&sym_meta);
            collected.push(CollectedImportFile {
                rel_path: clean_rel,
                bytes,
                executable,
            });
        }
    }

    collected.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(collected)
}

fn write_staged_skill_dir(
    skills_root: &Path,
    skill_dir: &Path,
    files: &BTreeMap<String, (String, bool)>,
) -> Result<(), CaptainError> {
    fs::create_dir_all(skill_dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed creating skill folder: {err}"),
            "Check data directory permissions.",
        )
    })?;
    set_dir_mode_0700(skill_dir)?;
    verify_child_under_root(skills_root, skill_dir)?;

    for (rel_path, (content, executable)) in files {
        let target = resolve_writable_skill_file(skill_dir, rel_path)?;
        fs::write(&target, content.as_bytes()).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed writing '{rel_path}': {err}"),
                "Check filesystem permissions.",
            )
        })?;
        set_skill_file_mode(&target, *executable)?;
    }
    Ok(())
}

fn copy_collected_skill_files(
    skills_root: &Path,
    dest_dir: &Path,
    files: &[CollectedImportFile],
) -> Result<(), CaptainError> {
    fs::create_dir_all(dest_dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed creating skill folder: {err}"),
            "Check data directory permissions.",
        )
    })?;
    set_dir_mode_0700(dest_dir)?;
    verify_child_under_root(skills_root, dest_dir)?;

    for item in files {
        let target = resolve_writable_skill_file(dest_dir, &item.rel_path)?;
        fs::write(&target, &item.bytes).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed writing imported file '{}': {err}", item.rel_path),
                "Check filesystem permissions.",
            )
        })?;
        set_skill_file_mode(&target, item.executable)?;
    }
    Ok(())
}

fn verify_child_under_root(root: &Path, child: &Path) -> Result<(), CaptainError> {
    let sym = fs::symlink_metadata(child).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed verifying skill directory: {err}"),
            "Check data directory permissions.",
        )
    })?;
    if sym.file_type().is_symlink() {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            "Skill directory cannot be a symlink.",
            "Remove the symlink and recreate the skill cleanly.",
        ));
    }
    let canon_root = fs::canonicalize(root).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed canonicalizing skills root: {err}"),
            "Check data directory permissions.",
        )
    })?;
    let canon_child = fs::canonicalize(child).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed canonicalizing skill directory: {err}"),
            "Check data directory permissions.",
        )
    })?;
    if canon_child.parent() != Some(canon_root.as_path()) {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            "Skill directory escapes the canonical skills root.",
            "Use a clean lowercase kebab-case slug.",
        ));
    }
    Ok(())
}

fn resolve_existing_skill_file(skill_dir: &Path, clean_rel: &str) -> Result<PathBuf, CaptainError> {
    let canon_root = fs::canonicalize(skill_dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::NotFound,
            format!("Skill folder does not exist on disk: {err}"),
            "Recreate or inspect the skill folder.",
        )
    })?;
    let mut cur = skill_dir.to_path_buf();
    for comp in Path::new(clean_rel).components() {
        match comp {
            Component::Normal(seg) => {
                cur.push(seg);
                let sym = fs::symlink_metadata(&cur).map_err(|_| {
                    CaptainError::new(
                        ErrorCode::NotFound,
                        format!("File '{clean_rel}' not found in skill folder."),
                        "Run `helmroom skill files <slug>` to see available files.",
                    )
                })?;
                if sym.file_type().is_symlink() {
                    return Err(CaptainError::new(
                        ErrorCode::WorktreeEscape,
                        format!("Symlink component detected along '{clean_rel}'."),
                        "Symlinks inside Captain skill folders are rejected.",
                    ));
                }
            }
            _ => {
                return Err(CaptainError::new(
                    ErrorCode::WorktreeEscape,
                    format!("Disallowed path component in '{clean_rel}'."),
                    "Use a clean relative forward-slash path.",
                ));
            }
        }
    }
    let canon_target = fs::canonicalize(&cur).map_err(|_| {
        CaptainError::new(
            ErrorCode::NotFound,
            format!("File '{clean_rel}' not found in skill folder."),
            "Run `helmroom skill files <slug>` to see available files.",
        )
    })?;
    if !canon_target.starts_with(&canon_root) {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("Path '{clean_rel}' escapes the skill folder."),
            "Use paths strictly contained inside the skill folder.",
        ));
    }
    Ok(canon_target)
}

fn resolve_writable_skill_file(skill_dir: &Path, clean_rel: &str) -> Result<PathBuf, CaptainError> {
    let canon_root = fs::canonicalize(skill_dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed canonicalizing skill directory: {err}"),
            "Check data directory permissions.",
        )
    })?;
    let parts: Vec<&str> = clean_rel.split('/').collect();
    let Some((file_name, parent_parts)) = parts.split_last() else {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Skill file path cannot be empty.",
            "Pass a clean relative path such as `SKILL.md` or `scripts/run.sh`.",
        ));
    };

    let mut cur = canon_root.clone();
    for dir_seg in parent_parts {
        cur.push(dir_seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CaptainError::new(
                        ErrorCode::WorktreeEscape,
                        format!("Refusing to traverse symlink directory '{dir_seg}'."),
                        "Remove symlinks inside the skill directory.",
                    ));
                }
                if !meta.is_dir() {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Path segment '{dir_seg}' is a file, not a directory."),
                        "Choose a different relative path.",
                    ));
                }
            }
            Err(_) => {
                fs::create_dir(&cur).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed creating subdirectory '{dir_seg}': {err}"),
                        "Check data directory permissions.",
                    )
                })?;
            }
        }
    }

    let canon_parent = fs::canonicalize(&cur).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed verifying skill subdirectory: {err}"),
            "Check data directory permissions.",
        )
    })?;
    if !canon_parent.starts_with(&canon_root) {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("Target directory for '{clean_rel}' escapes the skill folder."),
            "Use clean relative paths contained inside the skill folder.",
        ));
    }

    let target = canon_parent.join(file_name);
    if let Ok(meta) = fs::symlink_metadata(&target)
        && meta.file_type().is_symlink()
    {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("Refusing to write through symlink '{clean_rel}'."),
            "Remove the symlink before writing.",
        ));
    }
    Ok(target)
}

fn safe_remove_skill_dir(skills_root: &Path, slug: &str) -> Result<(), CaptainError> {
    let clean = validate_skill_slug(slug)?;
    let target = skills_root.join(&clean);
    let Ok(sym) = fs::symlink_metadata(&target) else {
        return Ok(());
    };
    if sym.file_type().is_symlink() {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("Refusing to remove symlinked skill path '{clean}'."),
            "Inspect the skills directory manually.",
        ));
    }
    verify_child_under_root(skills_root, &target)?;
    fs::remove_dir_all(&target).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed removing skill folder '{clean}': {err}"),
            "Check filesystem permissions for --data-dir.",
        )
    })?;
    Ok(())
}

fn prune_empty_parents(skill_dir: &Path, start: Option<&Path>) {
    let Ok(canon_root) = fs::canonicalize(skill_dir) else {
        return;
    };
    let mut cur = start.and_then(|p| fs::canonicalize(p).ok());
    while let Some(dir) = cur {
        if dir == canon_root || !dir.starts_with(&canon_root) {
            break;
        }
        let is_empty = fs::read_dir(&dir)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if !is_empty {
            break;
        }
        if fs::remove_dir(&dir).is_err() {
            break;
        }
        cur = dir.parent().map(Path::to_path_buf);
    }
}

fn list_skill_files_on_disk(skill_dir: &Path) -> Result<Vec<SkillFileMeta>, CaptainError> {
    let canon_root = fs::canonicalize(skill_dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed opening skill directory: {err}"),
            "Check data directory permissions.",
        )
    })?;
    let mut files = Vec::new();
    let mut stack: Vec<(PathBuf, Vec<String>)> = vec![(canon_root, Vec::new())];
    while let Some((dir, parts)) = stack.pop() {
        if parts.len() > MAX_SKILL_REL_PATH_DEPTH {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry_res in entries {
            let Ok(entry) = entry_res else {
                continue;
            };
            let os_name = entry.file_name();
            let Some(name) = os_name.to_str() else {
                continue;
            };
            if is_ignored_skill_dir(name) {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let mut next = parts.clone();
            next.push(name.to_string());
            if meta.is_dir() {
                stack.push((path, next));
            } else if meta.is_file() {
                let rel = next.join("/");
                if validate_skill_rel_path(&rel).is_err() {
                    continue;
                }
                files.push(SkillFileMeta {
                    path: rel,
                    size_bytes: meta.len(),
                    executable: is_file_executable(&meta),
                    updated_at: file_mtime_timestamp(&meta),
                });
                if files.len() >= MAX_SKILL_FILES {
                    break;
                }
            }
        }
    }
    files.sort_by(|a, b| {
        let a_skill = a.path == "SKILL.md";
        let b_skill = b.path == "SKILL.md";
        b_skill.cmp(&a_skill).then_with(|| a.path.cmp(&b.path))
    });
    Ok(files)
}

fn scan_skill_dir_stats(skill_dir: &Path) -> Result<(u32, u64), CaptainError> {
    if !skill_dir.exists() {
        return Ok((0, 0));
    }
    let files = list_skill_files_on_disk(skill_dir)?;
    let count = u32::try_from(files.len()).unwrap_or(u32::MAX);
    let total_bytes = files.iter().map(|f| f.size_bytes).sum();
    Ok((count, total_bytes))
}

fn count_regular_files_bounded(root: &Path, cap: usize) -> u32 {
    let mut count = 0usize;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_SKILL_REL_PATH_DEPTH || count >= cap {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry_res in entries {
            let Ok(entry) = entry_res else {
                continue;
            };
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                continue;
            };
            if is_ignored_skill_dir(name) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push((entry.path(), depth + 1));
            } else if meta.is_file() {
                count += 1;
                if count >= cap {
                    break;
                }
            }
        }
    }
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn file_mtime_timestamp(meta: &fs::Metadata) -> Timestamp {
    let secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0);
    Timestamp::from_unix_secs(secs)
}

#[cfg(unix)]
fn is_file_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    (meta.permissions().mode() & 0o111) != 0
}

#[cfg(not(unix))]
fn is_file_executable(_meta: &fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn set_skill_file_mode(path: &Path, executable: bool) -> Result<(), CaptainError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if executable { 0o755 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed setting file permissions ({mode:o}): {err}"),
            "Check file ownership in --data-dir.",
        )
    })
}

#[cfg(not(unix))]
fn set_skill_file_mode(_path: &Path, _executable: bool) -> Result<(), CaptainError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use helmroom_core::contract::CreateProjectRequest;
    use helmroom_core::provider::ProviderPlan;
    use helmroom_core::skills::InitialSkillFile;

    fn test_store() -> (tempfile::TempDir, CaptainStore, Principal) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = CaptainStore::open(dir.path().join("captain.db")).expect("open store");
        let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
        (dir, store, op)
    }

    #[test]
    fn skill_bundle_crud_executable_bit_and_frontmatter_refresh() {
        let (_dir, store, op) = test_store();

        let created = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: Some("rust-qa".to_string()),
                    name: Some("Rust QA".to_string()),
                    description: Some("Runs fmt and clippy".to_string()),
                    skill_md: None,
                    default_global: false,
                    files: vec![InitialSkillFile {
                        path: "scripts/check.sh".to_string(),
                        content: "#!/usr/bin/env bash\necho ok\n".to_string(),
                        executable: true,
                    }],
                },
            )
            .expect("create skill");
        assert_eq!(created.slug, "rust-qa");
        assert_eq!(created.file_count, 2);
        assert!(created.total_bytes > 0);
        assert!(Path::new(&created.disk_path).join("SKILL.md").exists());

        let (_, files) = store.list_skill_files(&op, "rust-qa").expect("list files");
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, "SKILL.md");
        assert!(!files[0].executable);
        assert_eq!(files[1].path, "scripts/check.sh");
        #[cfg(unix)]
        assert!(files[1].executable, "script must have +x mode");

        let (updated, _) = store
            .write_skill_file(
                &op,
                created.id.as_str(),
                "SKILL.md",
                "---\nname: \"Rust Strict QA\"\ndescription: >-\n  Verify fmt, clippy,\n  and workspace tests.\n---\n# Rust Strict QA\n",
                None,
            )
            .expect("write SKILL.md");
        assert_eq!(updated.name, "Rust Strict QA");
        assert_eq!(
            updated.description,
            "Verify fmt, clippy, and workspace tests."
        );

        let (with_ref, _) = store
            .write_skill_file(
                &op,
                "rust-qa",
                "references/checklist.md",
                "# List\n",
                Some(false),
            )
            .expect("write reference");
        assert_eq!(with_ref.file_count, 3);

        let after_del = store
            .delete_skill_file(&op, "rust-qa", "references/checklist.md")
            .expect("delete reference");
        assert_eq!(after_del.file_count, 2);
        assert!(!Path::new(&created.disk_path).join("references").exists());

        let (del_id, del_slug) = store.delete_skill(&op, "rust-qa").expect("delete skill");
        assert_eq!(del_id, created.id);
        assert_eq!(del_slug, "rust-qa");
        assert!(!Path::new(&created.disk_path).exists());
        assert!(store.get_skill(&op, "rust-qa").is_err());
    }

    #[test]
    fn resolve_skills_unions_global_project_mission_worker_deduplicated() {
        let (_dir, store, op) = test_store();
        let ws = WorkspaceId::default_workspace();

        let proj = store
            .create_project(
                &op,
                &CreateProjectRequest {
                    name: "Core".to_string(),
                    description: String::new(),
                    workspace_dir: String::new(),

                    parent_project_id: None,
                },
            )
            .expect("project");
        let mission = store
            .create_mission_full(
                &op,
                Some(&proj.id),
                None,
                Some("Alpha"),
                None,
                "Ship",
                "Goal",
                "",
                "main",
                ProviderPlan::Claude,
                None,
                None,
            )
            .expect("mission");
        let worker = store
            .spawn_worker(
                &op,
                &mission.id,
                "Builder",
                "Build feature",
                ProviderPlan::Claude,
            )
            .expect("worker");

        let s_global = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: Some("global-style".to_string()),
                    name: None,
                    description: Some("Global rules".to_string()),
                    skill_md: None,
                    default_global: true,
                    files: vec![],
                },
            )
            .expect("global skill");
        let s_proj = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: Some("proj-docs".to_string()),
                    name: None,
                    description: Some("Project docs".to_string()),
                    skill_md: None,
                    default_global: false,
                    files: vec![],
                },
            )
            .expect("proj skill");
        let s_miss = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: Some("mission-runbook".to_string()),
                    name: None,
                    description: Some("Mission runbook".to_string()),
                    skill_md: None,
                    default_global: false,
                    files: vec![],
                },
            )
            .expect("mission skill");
        let s_work = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: Some("worker-lint".to_string()),
                    name: None,
                    description: Some("Worker lint".to_string()),
                    skill_md: None,
                    default_global: false,
                    files: vec![],
                },
            )
            .expect("worker skill");

        store
            .attach_skill(
                &op,
                &s_proj.slug,
                SkillAttachmentScope::Project,
                Some(proj.id.as_str()),
            )
            .expect("attach proj");
        store
            .attach_skill(
                &op,
                &s_miss.slug,
                SkillAttachmentScope::Mission,
                Some(mission.id.as_str()),
            )
            .expect("attach mission");
        store
            .attach_skill(
                &op,
                &s_global.slug,
                SkillAttachmentScope::Mission,
                Some(mission.id.as_str()),
            )
            .expect("attach global again");
        store
            .attach_skill(
                &op,
                &s_work.slug,
                SkillAttachmentScope::Worker,
                Some(worker.id.as_str()),
            )
            .expect("attach worker");

        let captain_skills = store
            .resolve_skills_for_node(&ws, Some(&proj.id), Some(&mission.id), None)
            .expect("resolve captain");
        let captain_slugs: Vec<&str> = captain_skills.iter().map(|s| s.slug.as_str()).collect();
        assert_eq!(
            captain_slugs,
            vec!["global-style", "mission-runbook", "proj-docs"]
        );

        let worker_skills = store
            .resolve_skills_for_node(&ws, Some(&proj.id), Some(&mission.id), Some(&worker.id))
            .expect("resolve worker");
        let worker_slugs: Vec<&str> = worker_skills.iter().map(|s| s.slug.as_str()).collect();
        assert_eq!(
            worker_slugs,
            vec![
                "global-style",
                "mission-runbook",
                "proj-docs",
                "worker-lint"
            ]
        );

        store
            .detach_skill(&op, &s_global.slug, SkillAttachmentScope::Global, None)
            .expect("detach global");
        store
            .detach_skill(
                &op,
                &s_global.slug,
                SkillAttachmentScope::Mission,
                Some(mission.id.as_str()),
            )
            .expect("detach mission");
        let after_detach = store
            .resolve_skills_for_node(&ws, Some(&proj.id), Some(&mission.id), Some(&worker.id))
            .expect("resolve after detach");
        assert!(after_detach.iter().all(|s| s.slug != "global-style"));
    }

    #[test]
    fn import_and_discover_reject_escaping_symlinks_and_import_clean_folders() {
        let (_dir, store, op) = test_store();
        let src_root = tempfile::tempdir().expect("src root");
        let outside = tempfile::tempdir().expect("outside");
        fs::write(outside.path().join("secret.txt"), "top-secret").expect("write secret");

        let good_dir = src_root.path().join("Deploy_Helper");
        fs::create_dir_all(good_dir.join("scripts")).expect("mkdir");
        fs::write(
            good_dir.join("SKILL.md"),
            "---\nname: Deploy Helper\ndescription: Automates zero-downtime deploys\n---\n# Deploy\n",
        )
        .expect("write skill md");
        let script_path = good_dir.join("scripts/deploy.sh");
        fs::write(&script_path, "#!/bin/sh\necho deploy\n").expect("write script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).expect("chmod");
        }

        let found = store
            .discover_local_skill_dirs_in_roots(&op, &[src_root.path().to_path_buf()])
            .expect("discover");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].slug, "deploy-helper");
        assert_eq!(found[0].name, "Deploy Helper");
        assert!(found[0].has_skill_md);
        assert!(!found[0].already_imported);

        let imported = store
            .import_skill_from_dir(
                &op,
                &ImportSkillRequest {
                    path: good_dir.display().to_string(),
                    slug: None,
                    default_global: false,
                },
            )
            .expect("import clean skill");
        assert_eq!(imported.slug, "deploy-helper");
        assert_eq!(imported.name, "Deploy Helper");
        assert_eq!(imported.file_count, 2);

        let found_after = store
            .discover_local_skill_dirs_in_roots(&op, &[src_root.path().to_path_buf()])
            .expect("discover after");
        assert!(found_after[0].already_imported);

        #[cfg(unix)]
        {
            let evil_dir = src_root.path().join("evil-skill");
            fs::create_dir_all(&evil_dir).expect("mkdir evil");
            fs::write(evil_dir.join("SKILL.md"), "# Evil\n").expect("write md");
            std::os::unix::fs::symlink(
                outside.path().join("secret.txt"),
                evil_dir.join("leak.txt"),
            )
            .expect("create escaping symlink");

            let err = store
                .import_skill_from_dir(
                    &op,
                    &ImportSkillRequest {
                        path: evil_dir.display().to_string(),
                        slug: None,
                        default_global: false,
                    },
                )
                .expect_err("must reject escaping symlink");
            assert_eq!(err.code, ErrorCode::WorktreeEscape);

            let imported_dir = store.skill_folder_path("deploy-helper").expect("path");
            std::os::unix::fs::symlink(
                outside.path().join("secret.txt"),
                imported_dir.join("escape.txt"),
            )
            .expect("plant symlink");
            let read_err = store
                .read_skill_file(&op, "deploy-helper", "escape.txt")
                .expect_err("must reject reading symlink");
            assert_eq!(read_err.code, ErrorCode::WorktreeEscape);
            let write_err = store
                .write_skill_file(&op, "deploy-helper", "escape.txt", "overwrite", None)
                .expect_err("must reject writing symlink");
            assert_eq!(write_err.code, ErrorCode::WorktreeEscape);
            let del_err = store
                .delete_skill_file(&op, "deploy-helper", "escape.txt")
                .expect_err("must reject deleting symlink");
            assert_eq!(del_err.code, ErrorCode::WorktreeEscape);
        }
    }

    #[test]
    fn scoped_agent_token_permissions_are_fail_closed() {
        let (_dir, store, op) = test_store();
        let m1 = store
            .create_mission(&op, "M1", "G1", "", "main", ProviderPlan::Claude)
            .expect("m1");
        let m2 = store
            .create_mission(&op, "M2", "G2", "", "main", ProviderPlan::Claude)
            .expect("m2");
        let w1 = store
            .spawn_worker(&op, &m1.id, "W1", "Task", ProviderPlan::Claude)
            .expect("w1");

        let (tok_id, _) = store
            .mint_token(
                &op,
                "cap-m1",
                ActorType::Captain,
                &format!("captain:{}", m1.id.as_str()),
                Some(&m1.id),
                None,
                Scope::captain_scopes(),
                Some(3600),
            )
            .expect("mint cap token");
        let cap1 = Principal::captain(WorkspaceId::default_workspace(), tok_id, m1.id.clone());

        let global_skill = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: Some("org-rules".to_string()),
                    name: Some("Org Rules".to_string()),
                    description: Some("Shared rules".to_string()),
                    skill_md: None,
                    default_global: true,
                    files: vec![],
                },
            )
            .expect("global skill");

        assert_eq!(
            store
                .list_skills(&cap1, None, None, None, None)
                .expect("list")
                .len(),
            1
        );
        assert!(
            store
                .read_skill_file(&cap1, "org-rules", "SKILL.md")
                .is_ok()
        );

        assert_eq!(
            store
                .discover_local_skill_dirs(&cap1)
                .expect_err("discover forbidden")
                .code,
            ErrorCode::Forbidden
        );
        assert_eq!(
            store
                .import_skill_from_dir(
                    &cap1,
                    &ImportSkillRequest {
                        path: "/tmp".to_string(),
                        slug: None,
                        default_global: false,
                    },
                )
                .expect_err("import forbidden")
                .code,
            ErrorCode::Forbidden
        );
        assert_eq!(
            store
                .write_skill_file(&cap1, &global_skill.slug, "SKILL.md", "hijack", None)
                .expect_err("write global forbidden")
                .code,
            ErrorCode::Forbidden
        );
        assert_eq!(
            store
                .delete_skill(&cap1, &global_skill.slug)
                .expect_err("delete global forbidden")
                .code,
            ErrorCode::Forbidden
        );

        assert!(
            store
                .attach_skill(
                    &cap1,
                    "org-rules",
                    SkillAttachmentScope::Mission,
                    Some(m1.id.as_str())
                )
                .is_ok()
        );
        assert!(
            store
                .attach_skill(
                    &cap1,
                    "org-rules",
                    SkillAttachmentScope::Worker,
                    Some(w1.id.as_str())
                )
                .is_ok()
        );
        assert_eq!(
            store
                .attach_skill(
                    &cap1,
                    "org-rules",
                    SkillAttachmentScope::Mission,
                    Some(m2.id.as_str())
                )
                .expect_err("other mission forbidden")
                .code,
            ErrorCode::Forbidden
        );
        assert_eq!(
            store
                .attach_skill(&cap1, "org-rules", SkillAttachmentScope::Global, None)
                .expect_err("global attach forbidden")
                .code,
            ErrorCode::Forbidden
        );
    }

    #[test]
    fn auto_slug_derives_from_name_and_disambiguates_collisions() {
        let (_dir, store, op) = test_store();

        let first = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: None,
                    name: Some("My Skill".to_string()),
                    description: Some("First version".to_string()),
                    skill_md: None,
                    default_global: false,
                    files: vec![],
                },
            )
            .expect("first auto-slug");
        assert_eq!(first.slug, "my-skill");
        assert_eq!(first.name, "My Skill");

        let second = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: Some("   ".to_string()),
                    name: Some("My Skill!".to_string()),
                    description: Some("Second version".to_string()),
                    skill_md: None,
                    default_global: false,
                    files: vec![],
                },
            )
            .expect("second disambiguated");
        assert_eq!(second.slug, "my-skill-2");
        assert_eq!(second.name, "My Skill!");

        let third = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: None,
                    name: Some("My Skill".to_string()),
                    description: None,
                    skill_md: None,
                    default_global: false,
                    files: vec![],
                },
            )
            .expect("third disambiguated");
        assert_eq!(third.slug, "my-skill-3");

        let dup_explicit = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: Some("my-skill".to_string()),
                    name: Some("Explicit Duplicate".to_string()),
                    description: None,
                    skill_md: None,
                    default_global: false,
                    files: vec![],
                },
            )
            .expect_err("explicit duplicate must still conflict");
        assert_eq!(dup_explicit.code, ErrorCode::Conflict);

        let long_name = "a".repeat(63);
        let long_1 = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: None,
                    name: Some(long_name.clone()),
                    description: None,
                    skill_md: None,
                    default_global: false,
                    files: vec![],
                },
            )
            .expect("long 1");
        let long_2 = store
            .create_skill(
                &op,
                &CreateSkillRequest {
                    slug: None,
                    name: Some(long_name),
                    description: None,
                    skill_md: None,
                    default_global: false,
                    files: vec![],
                },
            )
            .expect("long 2");
        assert_eq!(long_1.slug.len(), 63);
        assert_eq!(long_2.slug.len(), 63);
        assert!(long_2.slug.ends_with("-2"));
    }

    #[test]
    fn skill_proposals_full_lifecycle_rbac_disk_apply_and_reject() {
        let (_dir, store, op) = test_store();
        let m1 = store
            .create_mission(&op, "M1", "Ship", "", "main", ProviderPlan::Claude)
            .expect("m1");
        let w1 = store
            .spawn_worker(&op, &m1.id, "Craft", "Improve skills", ProviderPlan::Claude)
            .expect("w1");

        let (wrk_tok_id, _) = store
            .mint_token(
                &op,
                "wrk-w1",
                ActorType::Worker,
                &format!("worker:{}", w1.id.as_str()),
                Some(&m1.id),
                Some(&w1.id),
                Scope::worker_scopes(),
                Some(3600),
            )
            .expect("mint worker token");
        let worker_principal = Principal::worker(
            WorkspaceId::default_workspace(),
            wrk_tok_id,
            m1.id.clone(),
            w1.id,
        );

        let proposal = store
            .create_skill_proposal(
                &worker_principal,
                &CreateSkillProposalRequest {
                    kind: SkillProposalKind::CreateSkill,
                    target_skill_id: None,
                    slug: None,
                    name: Some("Release Preflight".to_string()),
                    description: Some("Runs release audit checks".to_string()),
                    default_global: Some(true),
                    files: vec![SkillProposalFileChange {
                        path: "scripts/preflight.sh".to_string(),
                        content: Some("#!/usr/bin/env bash\necho preflight\n".to_string()),
                        executable: true,
                        delete: false,
                    }],
                    rationale: Some("Every crew should run this before cutting tags".to_string()),
                    mission_id: Some(m1.id.clone()),
                    worker_id: None,
                },
            )
            .expect("crewmate create proposal");
        assert_eq!(proposal.slug, "release-preflight");
        assert_eq!(proposal.status, SkillProposalStatus::Pending);
        assert!(proposal.default_global);
        assert_eq!(proposal.files.len(), 2);
        assert_eq!(proposal.files[0].path, "SKILL.md");

        let inbox_items = store
            .list_inbox(&op, Some(&m1.id), true)
            .expect("list mission inbox");
        assert!(
            inbox_items
                .iter()
                .any(|item| item.question.contains(proposal.id.as_str())),
            "creating a mission-linked proposal must create an actionable inbox item"
        );

        assert_eq!(
            store
                .approve_skill_proposal(&worker_principal, proposal.id.as_str(), None)
                .expect_err("crewmate cannot approve")
                .code,
            ErrorCode::Forbidden
        );
        assert_eq!(
            store
                .reject_skill_proposal(&worker_principal, proposal.id.as_str(), None)
                .expect_err("crewmate cannot reject")
                .code,
            ErrorCode::Forbidden
        );

        let (approved, created_skill) = store
            .approve_skill_proposal(&op, proposal.id.as_str(), Some("Looks great"))
            .expect("human approves create proposal");
        assert_eq!(approved.status, SkillProposalStatus::Approved);
        assert_eq!(approved.reviewed_by.as_deref(), Some("dub"));
        assert_eq!(approved.review_note, "Looks great");
        assert_eq!(created_skill.slug, "release-preflight");
        assert!(created_skill.default_global);
        assert_eq!(created_skill.file_count, 2);

        let script = store
            .read_skill_file(&op, "release-preflight", "scripts/preflight.sh")
            .expect("read applied script");
        assert_eq!(script.content, "#!/usr/bin/env bash\necho preflight\n");
        #[cfg(unix)]
        assert!(script.executable);

        assert_eq!(
            store
                .approve_skill_proposal(&op, proposal.id.as_str(), None)
                .expect_err("double approve must conflict")
                .code,
            ErrorCode::Conflict
        );

        let update_prop = store
            .create_skill_proposal(
                &worker_principal,
                &CreateSkillProposalRequest {
                    kind: SkillProposalKind::UpdateSkill,
                    target_skill_id: Some("release-preflight".to_string()),
                    slug: None,
                    name: None,
                    description: Some("Updated preflight description".to_string()),
                    default_global: None,
                    files: vec![
                        SkillProposalFileChange {
                            path: "scripts/preflight.sh".to_string(),
                            content: None,
                            executable: false,
                            delete: true,
                        },
                        SkillProposalFileChange {
                            path: "references/checklist.md".to_string(),
                            content: Some("# Checklist\n- fmt\n- clippy\n".to_string()),
                            executable: false,
                            delete: false,
                        },
                    ],
                    rationale: Some("Replace bash helper with checklist".to_string()),
                    mission_id: None,
                    worker_id: None,
                },
            )
            .expect("crewmate update proposal on global skill");
        assert!(update_prop.default_global);

        let (approved_upd, updated_skill) = store
            .approve_skill_proposal(&op, update_prop.id.as_str(), Some("Applied"))
            .expect("human approves update proposal");
        assert_eq!(approved_upd.status, SkillProposalStatus::Approved);
        assert!(updated_skill.default_global);
        assert_eq!(updated_skill.description, "Updated preflight description");
        assert_eq!(updated_skill.file_count, 2);
        assert!(
            store
                .read_skill_file(&op, "release-preflight", "scripts/preflight.sh")
                .is_err()
        );
        let ref_doc = store
            .read_skill_file(&op, "release-preflight", "references/checklist.md")
            .expect("new reference file written");
        assert!(ref_doc.content.contains("clippy"));

        let to_reject = store
            .create_skill_proposal(
                &worker_principal,
                &CreateSkillProposalRequest {
                    kind: SkillProposalKind::CreateSkill,
                    target_skill_id: None,
                    slug: None,
                    name: Some("Noisy Experiment".to_string()),
                    description: Some("Experimental".to_string()),
                    default_global: Some(false),
                    files: vec![],
                    rationale: Some("Testing reject".to_string()),
                    mission_id: None,
                    worker_id: None,
                },
            )
            .expect("proposal to reject");
        let rejected = store
            .reject_skill_proposal(&op, to_reject.id.as_str(), Some("Out of scope"))
            .expect("human rejects");
        assert_eq!(rejected.status, SkillProposalStatus::Rejected);
        assert_eq!(rejected.review_note, "Out of scope");
        assert!(store.get_skill(&op, "noisy-experiment").is_err());

        let pending_only = store
            .list_skill_proposals(&op, Some(SkillProposalStatus::Pending))
            .expect("list pending");
        assert!(pending_only.is_empty());
        let all = store.list_skill_proposals(&op, None).expect("list all");
        assert_eq!(all.len(), 3);
    }
}
