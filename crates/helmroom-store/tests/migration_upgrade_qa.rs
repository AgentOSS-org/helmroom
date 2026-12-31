use helmroom_core::auth::Principal;
use helmroom_core::contract::CreateAccountRequest;
use helmroom_core::provider::{ProviderPlan, ReasoningEffort};
use helmroom_core::types::{PromptCacheTelemetry, WorkspaceId};
use helmroom_store::CaptainStore;
use rusqlite::{Connection, params};

const MIGRATIONS_1_TO_6: &[(i64, &str)] = &[
    (1, include_str!("../migrations/001_init.sql")),
    (2, include_str!("../migrations/002_tree_chat_workspace.sql")),
    (
        3,
        include_str!("../migrations/003_models_usage_defaults.sql"),
    ),
    (
        4,
        include_str!("../migrations/004_projects_and_accounts.sql"),
    ),
    (
        5,
        include_str!("../migrations/005_account_auth_metadata.sql"),
    ),
    (
        6,
        include_str!("../migrations/006_clean_placeholder_accounts.sql"),
    ),
];

#[test]
fn migration_007_purges_legacy_local_folder_accounts_and_preserves_setup_accounts() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("captain.db");

    {
        let conn = Connection::open(&db_path).expect("open raw sqlite");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);",
        )
        .expect("create schema_migrations");
        for (version, sql) in MIGRATIONS_1_TO_6 {
            conn.execute_batch(sql).expect("apply migration");
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, 1700000000)",
                params![version],
            )
            .expect("record migration");
        }

        conn.execute(
            "INSERT INTO provider_accounts (
                id, workspace_id, provider, label, config_dir, env_var_name, secret_value,
                enabled, is_default, five_hour_left_pct, five_hour_resets_at, weekly_left_pct,
                weekly_resets_at, credit_balance_micros, local_tokens_5h, local_tokens_7d,
                cache_hit_pct, estimated_cost_micros, status_note, last_probed_at,
                created_at, updated_at, auth_method, workspace_ref
            ) VALUES (
                'acc-legacy-claude', 'default', 'claude', 'Personal', '~/.claude', '', '',
                1, 1, 78, 'in 3h', 85, 'in 5d', NULL, 1200, 9000, 42, 0,
                'Signed in - local sessions read', 1700000100, 1700000000, 1700000100, 'local', ''
            )",
            [],
        )
        .expect("insert legacy claude local folder");

        conn.execute(
            "INSERT INTO provider_accounts (
                id, workspace_id, provider, label, config_dir, env_var_name, secret_value,
                enabled, is_default, five_hour_left_pct, five_hour_resets_at, weekly_left_pct,
                weekly_resets_at, credit_balance_micros, local_tokens_5h, local_tokens_7d,
                cache_hit_pct, estimated_cost_micros, status_note, last_probed_at,
                created_at, updated_at, auth_method, workspace_ref
            ) VALUES (
                'acc-legacy-gemini', 'default', 'gemini', 'Default', '~/.gemini', '', '',
                1, 1, NULL, '', NULL, '', NULL, 0, 0, 0, 0,
                'Signed in locally', 1700000100, 1700000000, 1700000100, '', ''
            )",
            [],
        )
        .expect("insert legacy gemini local folder");

        conn.execute(
            "INSERT INTO provider_accounts (
                id, workspace_id, provider, label, config_dir, env_var_name, secret_value,
                enabled, is_default, five_hour_left_pct, five_hour_resets_at, weekly_left_pct,
                weekly_resets_at, credit_balance_micros, local_tokens_5h, local_tokens_7d,
                cache_hit_pct, estimated_cost_micros, status_note, last_probed_at,
                created_at, updated_at, auth_method, workspace_ref
            ) VALUES (
                'acc-real-claude', 'default', 'claude', 'Max Seat', '', 'CLAUDE_CODE_OAUTH_TOKEN',
                'sk-ant-oat01-real-token-1234', 1, 0, 91, 'in 4h', 94, 'in 6d', NULL, 0, 0, 0, 0,
                'Live Claude usage refreshed', 1700000200, 1700000000, 1700000200, 'setup_token', ''
            )",
            [],
        )
        .expect("insert real setup_token claude account");

        conn.execute(
            "INSERT INTO provider_accounts (
                id, workspace_id, provider, label, config_dir, env_var_name, secret_value,
                enabled, is_default, five_hour_left_pct, five_hour_resets_at, weekly_left_pct,
                weekly_resets_at, credit_balance_micros, local_tokens_5h, local_tokens_7d,
                cache_hit_pct, estimated_cost_micros, status_note, last_probed_at,
                created_at, updated_at, auth_method, workspace_ref
            ) VALUES (
                'acc-real-gemini', 'default', 'gemini', 'user@example.com',
                '/tmp/captain/profiles/gemini/seat-1', 'GEMINI_CLI_HOME', '', 1, 1,
                NULL, '', 88, 'in 20h', NULL, 0, 0, 0, 0,
                'Live Gemini plan quota refreshed', 1700000200, 1700000000, 1700000200,
                'browser_oauth', ''
            )",
            [],
        )
        .expect("insert real oauth gemini account");
    }

    let store = CaptainStore::open(&db_path).expect("upgrade db through migration 007");
    let ws = WorkspaceId::default_workspace();
    let remaining = store
        .list_provider_accounts(&ws, None)
        .expect("list upgraded accounts");

    let ids: Vec<&str> = remaining.iter().map(|a| a.id.as_str()).collect();
    assert!(
        !ids.contains(&"acc-legacy-claude"),
        "migration 007 must remove legacy ~/.claude local folder row"
    );
    assert!(
        !ids.contains(&"acc-legacy-gemini"),
        "migration 007 must remove legacy ~/.gemini local folder row"
    );
    assert!(
        ids.contains(&"acc-real-claude"),
        "migration 007 must preserve real setup_token account"
    );
    let gemini_acc = remaining
        .iter()
        .find(|a| a.id.as_str() == "acc-real-gemini")
        .expect("migration 008 must migrate existing gemini seat to agy_cli");
    assert_eq!(gemini_acc.auth_method, "agy_cli");
    assert!(gemini_acc.config_dir.is_empty());
    assert!(gemini_acc.env_var_name.is_empty());
}

#[test]
fn profile_provider_or_account_change_clears_session_id() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = CaptainStore::open(tmp.path().join("captain.db")).expect("open store");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");

    let mission = store
        .create_mission(&op, "George", "", "", "main", ProviderPlan::Claude)
        .expect("create mission");

    let seat2 = store
        .create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::Claude,
                label: "Seat 2".to_string(),
                auth_method: "setup_token".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: String::new(),
                env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
                secret_value: "sk-ant-oat01-seat-2".to_string(),
                is_default: false,
            },
        )
        .expect("create seat 2");

    store
        .set_captain_session(&ws, &mission.id, "sess-initial-1")
        .expect("set session");
    let with_session = store.get_mission(&op, &mission.id).expect("get mission");
    assert_eq!(
        with_session.captain_session_id.as_deref(),
        Some("sess-initial-1")
    );

    let same_provider = store
        .update_mission_profile(
            &op,
            &mission.id,
            ProviderPlan::Claude,
            "claude-opus-4-6",
            ReasoningEffort::High,
            None,
        )
        .expect("update model only");
    assert_eq!(
        same_provider.captain_session_id.as_deref(),
        Some("sess-initial-1"),
        "changing only model/reasoning on same provider must retain session id"
    );

    let switched_account = store
        .update_mission_profile(
            &op,
            &mission.id,
            ProviderPlan::Claude,
            "claude-opus-4-6",
            ReasoningEffort::High,
            Some(&seat2.id),
        )
        .expect("switch account");
    assert_eq!(
        switched_account.captain_session_id, None,
        "switching account seat must clear stale session id"
    );

    store
        .set_captain_session(&ws, &mission.id, "sess-seat-2")
        .expect("set seat 2 session");
    let switched_provider = store
        .update_mission_profile(
            &op,
            &mission.id,
            ProviderPlan::Gemini,
            "gemini-2.5-pro",
            ReasoningEffort::Medium,
            None,
        )
        .expect("switch provider");
    assert_eq!(
        switched_provider.captain_session_id, None,
        "switching provider must clear stale session id"
    );
}

#[test]
fn migration_018_repairs_corrupt_codex_context_tokens_and_delete_project_preserves_captains() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");
    let store = CaptainStore::open(&db_path).expect("open store");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "operator:tester");

    let proj = store
        .create_project(
            &op,
            &helmroom_core::contract::CreateProjectRequest {
                name: "Temp Project".to_string(),
                description: "To be deleted".to_string(),
                workspace_dir: String::new(),

                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )
        .expect("create project");
    let mission = store
        .create_mission_full(
            &op,
            Some(&proj.id),
            None,
            Some("CodexLead"),
            Some("compass"),
            "Codex Mission",
            "Test migration 018",
            "",
            "main",
            ProviderPlan::Codex,
            Some("gpt-5.4"),
            Some(ReasoningEffort::Medium),
        )
        .expect("create codex mission");

    store
        .record_node_usage(
            &ws,
            &mission.id,
            None,
            700_000,
            177_599,
            28_365,
            11_200_000,
            0,
            Some(11_900_000),
        )
        .expect("inject corrupt pre-fix context_tokens");
    drop(store);

    let raw = rusqlite::Connection::open(&db_path).expect("raw sqlite");
    raw.execute("DELETE FROM schema_migrations WHERE version >= 18", [])
        .expect("rewind migration 18");
    drop(raw);

    let reopened = CaptainStore::open(&db_path).expect("reopen store running migration 18");
    let repaired = reopened
        .get_mission(&op, &mission.id)
        .expect("get repaired mission");
    assert_eq!(
        repaired.usage.context_tokens, 0,
        "migration 018 must zero out impossible pre-fix Codex context_tokens (>400K)"
    );

    reopened
        .delete_project(&op, &proj.id)
        .expect("delete project");
    assert!(
        reopened
            .list_projects(&op)
            .expect("list projects")
            .iter()
            .all(|p| p.id != proj.id),
        "deleted project must no longer appear"
    );
    let intact = reopened
        .get_mission(&op, &mission.id)
        .expect("mission remains intact");
    assert_eq!(
        intact.project_id, None,
        "deleting a project must ungroup its Captains without deleting them"
    );
}

#[test]
fn migration_019_pins_upgrade_idempotency_crud_search_and_context_order() {
    use helmroom_core::auth::Scope;
    use helmroom_core::pins::{CreatePinRequest, PinFilter, PinScope, UpdatePinRequest};

    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");
    let store = CaptainStore::open(&db_path).expect("open store");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");

    drop(store);
    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        raw.execute("DELETE FROM schema_migrations WHERE version >= 19", [])
            .expect("rewind migration 19");
    }
    let store = CaptainStore::open(&db_path).expect("reopen running migration 019 again");
    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        let latest: i64 = raw
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })
            .expect("latest version");
        assert!(latest >= 19);
    }

    let proj = store
        .create_project(
            &op,
            &helmroom_core::contract::CreateProjectRequest {
                name: "Alpha".to_string(),
                description: "Core project".to_string(),
                workspace_dir: String::new(),

                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )
        .expect("create project");
    let mission = store
        .create_mission_full(
            &op,
            Some(&proj.id),
            None,
            Some("Nova"),
            Some("nova"),
            "Launch",
            "Ship Pins",
            "",
            "main",
            ProviderPlan::Claude,
            Some("claude-sonnet-4-6"),
            Some(ReasoningEffort::Medium),
        )
        .expect("create mission");
    let worker = store
        .spawn_worker_with_profile(
            &op,
            &mission.id,
            None,
            Some("PinSmith"),
            Some("scout"),
            "Build Pins",
            "Implement pins",
            Some(ProviderPlan::Codex),
            Some("gpt-5.4"),
            Some(ReasoningEffort::Medium),
            None,
        )
        .expect("spawn worker");

    let global_pin = store
        .create_pin(
            &op,
            &CreatePinRequest {
                scope: PinScope::Global,
                title: "Release Command".to_string(),
                body: Some("cargo test --workspace --locked --offline".to_string()),
                tags: vec!["#Ops".to_string(), "ops".to_string(), "CI".to_string()],
                include_in_agent_context: true,
                ..Default::default()
            },
        )
        .expect("create global pin");
    assert!(global_pin.id.as_str().starts_with("pin-"));
    assert_eq!(global_pin.tags, vec!["ops", "ci"]);

    let project_pin = store
        .create_pin(
            &op,
            &CreatePinRequest {
                scope: PinScope::Project,
                project_id: Some(proj.id.clone()),
                title: "Project Style".to_string(),
                body: Some("Use tokens.css variables only".to_string()),
                tags: vec!["ui".to_string()],
                include_in_agent_context: true,
                ..Default::default()
            },
        )
        .expect("create project pin");

    let mission_pin = store
        .create_pin(
            &op,
            &CreatePinRequest {
                scope: PinScope::Mission,
                mission_id: Some(mission.id.clone()),
                title: "Migration Version".to_string(),
                body: Some("PinSmith owns 019_pins.sql".to_string()),
                tags: vec!["sqlite".to_string()],
                include_in_agent_context: true,
                ..Default::default()
            },
        )
        .expect("create mission pin");

    let worker_pin = store
        .create_pin(
            &op,
            &CreatePinRequest {
                scope: PinScope::Worker,
                worker_id: Some(worker.id.clone()),
                title: "Scratch Note".to_string(),
                body: Some("Remember clippy -D warnings".to_string()),
                tags: vec!["lint".to_string()],
                include_in_agent_context: true,
                ..Default::default()
            },
        )
        .expect("create worker pin");
    assert_eq!(worker_pin.mission_id.as_ref(), Some(&mission.id));

    let _private_pin = store
        .create_pin(
            &op,
            &CreatePinRequest {
                scope: PinScope::Global,
                title: "Human Reminder".to_string(),
                body: Some("Coffee at 3pm".to_string()),
                include_in_agent_context: false,
                ..Default::default()
            },
        )
        .expect("create non-context pin");

    let by_tag = store
        .list_pins(
            &op,
            &PinFilter {
                tag: Some("#OPS".to_string()),
                ..Default::default()
            },
        )
        .expect("filter by tag");
    assert_eq!(by_tag.len(), 1);
    assert_eq!(by_tag[0].id, global_pin.id);

    let by_query = store
        .list_pins(
            &op,
            &PinFilter {
                q: Some("tokens.css".to_string()),
                ..Default::default()
            },
        )
        .expect("filter by query");
    assert_eq!(by_query.len(), 1);
    assert_eq!(by_query[0].id, project_pin.id);

    let ctx_pins = store
        .list_context_pins_for_node(&ws, Some(&proj.id), &mission.id, Some(&worker.id))
        .expect("list context pins");
    let ctx_ids: Vec<&str> = ctx_pins.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ctx_ids,
        vec![
            global_pin.id.as_str(),
            project_pin.id.as_str(),
            mission_pin.id.as_str(),
            worker_pin.id.as_str(),
        ]
    );

    let cap_ctx = store
        .list_context_pins_for_node(&ws, Some(&proj.id), &mission.id, None)
        .expect("captain context pins");
    assert_eq!(cap_ctx.len(), 3);

    let updated = store
        .update_pin(
            &op,
            &mission_pin.id,
            &UpdatePinRequest {
                title: Some("Migration 019".to_string()),
                tags: Some(vec!["db".to_string(), "SQLite".to_string()]),
                include_in_agent_context: Some(false),
                ..Default::default()
            },
        )
        .expect("update pin");
    assert_eq!(updated.title, "Migration 019");
    assert_eq!(updated.tags, vec!["db", "sqlite"]);
    assert!(!updated.include_in_agent_context);

    let (_, worker_tok) = store
        .mint_token(
            &op,
            "worker-pin-test",
            helmroom_core::auth::ActorType::Worker,
            &format!("worker:{}", worker.id.as_str()),
            Some(&mission.id),
            Some(&worker.id),
            Scope::worker_scopes(),
            Some(3600),
        )
        .expect("mint worker token");
    let worker_principal = store
        .resolve_bearer_token(&worker_tok)
        .expect("resolve")
        .expect("principal");
    let forbidden = store.create_pin(
        &worker_principal,
        &CreatePinRequest {
            scope: PinScope::Global,
            title: "Illegal Global".to_string(),
            body: Some("Nope".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(
        forbidden.expect_err("must forbid global write").code,
        helmroom_core::error::ErrorCode::Forbidden
    );

    let deleted = store
        .delete_pin(&op, &worker_pin.id)
        .expect("delete worker pin");
    assert_eq!(deleted.id, worker_pin.id);
    assert!(store.get_pin(&op, &worker_pin.id).is_err());
}

#[test]
fn migration_020_schedules_upgrades_cleanly_and_cascades_runs_on_delete() {
    use helmroom_core::auth::ActorType;
    use helmroom_core::clock::Timestamp;
    use helmroom_core::schedules::{
        CreateScheduleRequest, OverlapPolicy, ScheduleKind, ScheduleRunOutcome,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");
    let store = CaptainStore::open(&db_path).expect("open store");
    drop(store);

    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        raw.execute_batch(
            "DROP TABLE IF EXISTS scheduled_prompt_runs;
             DROP TABLE IF EXISTS scheduled_prompts;
             DELETE FROM schema_migrations WHERE version >= 20;",
        )
        .expect("rewind migration 020");
    }

    let upgraded = CaptainStore::open(&db_path).expect("upgrade to migration 020");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "operator:tester");
    let mission = upgraded
        .create_mission(&op, "Nova", "Timers", "", "main", ProviderPlan::Claude)
        .expect("create mission");

    let created = upgraded
        .create_schedule(
            &op,
            &CreateScheduleRequest {
                mission_id: mission.id,
                worker_id: None,
                name: "Daily Digest".to_string(),
                prompt: "Summarize work".to_string(),
                kind: ScheduleKind::Cron,
                interval_secs: None,
                cron_expr: Some("0 9 * * 1-5".to_string()),
                tz_offset_mins: Some(-360),
                tz_label: Some("UTC-06:00".to_string()),
                run_at: None,
                overlap_policy: Some(OverlapPolicy::SkipIfBusy),
            },
        )
        .expect("create cron schedule");
    let (_, run) = upgraded
        .record_schedule_run(
            &ws,
            &created.id,
            Timestamp::from_unix_secs(0),
            ScheduleRunOutcome::Manual,
            "manual trigger",
            None,
            ActorType::Operator,
            "operator:tester",
            false,
        )
        .expect("record run");
    assert_eq!(run.schedule_id, created.id);
    assert_eq!(
        upgraded
            .list_schedule_runs(&op, &created.id, 10)
            .expect("list runs")
            .len(),
        1
    );

    upgraded
        .delete_schedule(&op, &created.id)
        .expect("delete schedule");
    drop(upgraded);

    let raw = Connection::open(&db_path).expect("raw check");
    let remaining_runs: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM scheduled_prompt_runs WHERE schedule_id = ?1",
            params![created.id.as_str()],
            |r| r.get(0),
        )
        .expect("count cascaded runs");
    assert_eq!(
        remaining_runs, 0,
        "deleting a schedule must cascade-delete its runs"
    );
}

#[test]
fn migration_021_skills_upgrades_from_v18_and_cascades_attachments() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");

    {
        let store = CaptainStore::open(&db_path).expect("open store");
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws, "dub");
        let mission = store
            .create_mission(&op, "M", "G", "", "main", ProviderPlan::Claude)
            .expect("mission");
        let skill = store
            .create_skill(
                &op,
                &helmroom_core::skills::CreateSkillRequest {
                    slug: Some("upgrade-check".to_string()),
                    name: Some("Upgrade Check".to_string()),
                    description: Some("Verifies migration 021".to_string()),
                    skill_md: None,
                    default_global: false,
                    files: vec![],
                },
            )
            .expect("create skill");
        store
            .attach_skill(
                &op,
                &skill.slug,
                helmroom_core::skills::SkillAttachmentScope::Mission,
                Some(mission.id.as_str()),
            )
            .expect("attach");
    }

    let raw = Connection::open(&db_path).expect("raw sqlite");
    raw.execute("DELETE FROM schema_migrations WHERE version >= 21", [])
        .expect("rewind migration 21");
    drop(raw);

    let reopened = CaptainStore::open(&db_path).expect("reopen applying migration 21");
    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    let loaded = reopened
        .get_skill(&op, "upgrade-check")
        .expect("skill preserved across idempotent migration");
    assert_eq!(loaded.attachments.len(), 1);

    reopened
        .delete_skill(&op, "upgrade-check")
        .expect("delete skill");
    let raw = Connection::open(&db_path).expect("raw sqlite check");
    let remaining_atts: i64 = raw
        .query_row("SELECT COUNT(*) FROM skill_attachments", [], |r| r.get(0))
        .expect("count attachments");
    assert_eq!(
        remaining_atts, 0,
        "ON DELETE CASCADE must clean up skill_attachments when skill is deleted"
    );
}

#[test]
fn migration_022_chat_attachments_upgrade_and_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");

    let migrations_1_to_21: &[(i64, &str)] = &[
        (1, include_str!("../migrations/001_init.sql")),
        (2, include_str!("../migrations/002_tree_chat_workspace.sql")),
        (
            3,
            include_str!("../migrations/003_models_usage_defaults.sql"),
        ),
        (
            4,
            include_str!("../migrations/004_projects_and_accounts.sql"),
        ),
        (
            5,
            include_str!("../migrations/005_account_auth_metadata.sql"),
        ),
        (
            6,
            include_str!("../migrations/006_clean_placeholder_accounts.sql"),
        ),
        (
            7,
            include_str!("../migrations/007_remove_local_folder_accounts.sql"),
        ),
        (
            8,
            include_str!("../migrations/008_migrate_gemini_to_agy.sql"),
        ),
        (9, include_str!("../migrations/009_briefing_version.sql")),
        (10, include_str!("../migrations/010_context_tokens.sql")),
        (11, include_str!("../migrations/011_usage_buckets.sql")),
        (
            12,
            include_str!("../migrations/012_chat_routing_targets.sql"),
        ),
        (
            13,
            include_str!("../migrations/013_max_concurrent_workers.sql"),
        ),
        (
            14,
            include_str!("../migrations/014_shared_file_activity.sql"),
        ),
        (
            15,
            include_str!("../migrations/015_project_worker_defaults.sql"),
        ),
        (
            16,
            include_str!("../migrations/016_persistent_agent_runs.sql"),
        ),
        (
            17,
            include_str!("../migrations/017_account_cli_command.sql"),
        ),
        (
            18,
            include_str!("../migrations/018_repair_corrupt_context_tokens.sql"),
        ),
        (19, include_str!("../migrations/019_pins.sql")),
        (20, include_str!("../migrations/020_schedules.sql")),
        (21, include_str!("../migrations/021_skills.sql")),
    ];

    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        raw.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);",
        )
        .expect("create schema_migrations");
        for (version, sql) in migrations_1_to_21 {
            raw.execute_batch(sql).expect("apply migration");
            raw.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, 1700000000)",
                params![version],
            )
            .expect("record migration");
        }
        raw.execute(
            "INSERT INTO missions (id, workspace_id, title, goal, repo_path, target_branch, captain_provider, status, created_at, updated_at) VALUES ('m-pre22', 'default', 'Pre22', 'Upgrade check', '', 'main', 'claude', 'active', 1700000000, 1700000000)",
            [],
        )
        .expect("seed mission");
        raw.execute(
            "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at) VALUES ('chat-pre22', 'default', 'm-pre22', NULL, NULL, NULL, NULL, 'm-pre22', 'You', 'human', 'Nova', 'human_direct', 'Legacy message before mig 022', 1700000001)",
            [],
        )
        .expect("seed legacy chat message");
    }

    let store = CaptainStore::open(&db_path).expect("upgrade db through migration 022");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws, "dub");
    let mid = helmroom_core::types::MissionId::parse("m-pre22").expect("mission id");

    let before = store
        .list_chat_messages(&op, &mid, None)
        .expect("list legacy chat");
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].id, "chat-pre22");
    assert!(before[0].attachments.is_empty());

    let uploaded = store
        .upload_shared_attachment(
            &op,
            &mid,
            "screen shot (1).png",
            Some("image/png"),
            b"\x89PNG\r\n\x1a\nfake",
        )
        .expect("upload attachment");
    assert!(uploaded.rel_path.starts_with("attachments/"));
    assert_eq!(uploaded.name, "screen_shot__1_.png");
    assert_eq!(uploaded.mime_type, "image/png");
    assert_eq!(uploaded.size_bytes, 12);

    let sent = store
        .send_chat_message_with_attachments(
            &op,
            &mid,
            None,
            None,
            None,
            "",
            std::slice::from_ref(&uploaded.rel_path),
        )
        .expect("send attachment-only chat");
    assert!(sent.body.is_empty());
    assert_eq!(sent.attachments.len(), 1);
    assert_eq!(sent.attachments[0].rel_path, uploaded.rel_path);
    assert_eq!(sent.attachments[0].name, "screen_shot__1_.png");

    drop(store);
    {
        let raw = Connection::open(&db_path).expect("raw sqlite rewind");
        raw.execute("DELETE FROM schema_migrations WHERE version >= 22", [])
            .expect("rewind migration 22");
    }
    let reopened = CaptainStore::open(&db_path).expect("reopen idempotent migration 22");
    let after = reopened
        .list_chat_messages(&op, &mid, None)
        .expect("list after reopen");
    assert_eq!(after.len(), 2);
    assert_eq!(after[1].attachments.len(), 1);
    assert_eq!(after[1].attachments[0].rel_path, uploaded.rel_path);
    assert!(!after[1].attachments[0].abs_path.is_empty());
}

#[test]
fn legacy_captain_data_dir_migrates_losslessly_and_is_idempotent() {
    use helmroom_store::maybe_migrate_legacy_captain_data_dir;

    let root = tempfile::tempdir().expect("tempdir");
    let legacy_dir = root.path().join("org.agentoss.captain");
    let target_dir = root.path().join("org.agentoss.helmroom");
    std::fs::create_dir_all(&legacy_dir).expect("create legacy dir");

    let legacy_db = legacy_dir.join("captain.db");
    let legacy_store = CaptainStore::open(&legacy_db).expect("open legacy store");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws, "dub");
    let mission = legacy_store
        .create_mission_full(
            &op,
            None,
            None,
            Some("Admiral"),
            Some("compass"),
            "Legacy Migration Mission",
            "Verify lossless rebrand copy",
            "",
            "main",
            ProviderPlan::Claude,
            Some("claude-sonnet-4-6"),
            Some(ReasoningEffort::High),
        )
        .expect("create legacy mission");
    let shared_file = legacy_store
        .write_shared_file(&op, &mission.id, "briefs/plan.md", "# Legacy Brief\n")
        .expect("write shared file");
    assert_eq!(shared_file.path, "briefs/plan.md");

    std::fs::create_dir_all(legacy_dir.join("skills/demo-skill")).expect("create legacy skill");
    std::fs::write(
        legacy_dir.join("skills/demo-skill/SKILL.md"),
        "---\nname: Demo Skill\n---\nbody\n",
    )
    .expect("write skill");
    std::fs::create_dir_all(legacy_dir.join("profiles/codex/seat-1")).expect("create profile");
    std::fs::write(
        legacy_dir.join("profiles/codex/seat-1/config.toml"),
        "cli_auth_credentials_store = \"file\"\n",
    )
    .expect("write profile");
    std::fs::write(legacy_dir.join("auth.token"), "legacy-secret-token\n")
        .expect("write auth.token");
    std::fs::write(legacy_dir.join("daemon.json"), "{\"port\":7710}\n").expect("write daemon.json");
    std::fs::create_dir_all(legacy_dir.join("runs")).expect("create volatile runs");
    std::fs::write(legacy_dir.join("runs/run-1.stdout"), "volatile").expect("write run log");
    std::fs::write(legacy_dir.join("captaind.pid"), "99999\n").expect("write pid");
    std::fs::create_dir_all(
        legacy_dir
            .join("shared")
            .join(mission.id.as_str())
            .join("worktrees/app/target/debug"),
    )
    .expect("create target cache");
    std::fs::write(
        legacy_dir
            .join("shared")
            .join(mission.id.as_str())
            .join("worktrees/app/target/debug/huge.bin"),
        "build-cache",
    )
    .expect("write target cache");
    std::fs::create_dir_all(
        legacy_dir
            .join("shared")
            .join(mission.id.as_str())
            .join("worktrees/app/node_modules/pkg"),
    )
    .expect("create node_modules");
    std::fs::write(
        legacy_dir
            .join("shared")
            .join(mission.id.as_str())
            .join("worktrees/app/node_modules/pkg/index.js"),
        "module.exports = {};",
    )
    .expect("write node_modules");

    let legacy_db_before = std::fs::read(&legacy_db).expect("read legacy db before");

    let migrated = maybe_migrate_legacy_captain_data_dir(&target_dir).expect("migrate legacy dir");
    assert!(
        migrated,
        "first migration into empty target must return true"
    );

    let legacy_db_after = std::fs::read(&legacy_db).expect("read legacy db after");
    assert_eq!(
        legacy_db_before, legacy_db_after,
        "legacy captain.db must remain byte-for-byte untouched"
    );
    assert!(legacy_dir.join("runs/run-1.stdout").is_file());
    assert!(legacy_dir.join("captaind.pid").is_file());

    assert!(target_dir.join("helmroom.db").is_file());
    assert!(
        target_dir
            .join("shared")
            .join(mission.id.as_str())
            .join("briefs/plan.md")
            .is_file()
    );
    assert!(target_dir.join("skills/demo-skill/SKILL.md").is_file());
    assert!(
        target_dir
            .join("profiles/codex/seat-1/config.toml")
            .is_file()
    );
    assert_eq!(
        std::fs::read_to_string(target_dir.join("auth.token")).expect("read migrated auth.token"),
        "legacy-secret-token\n"
    );
    assert_eq!(
        std::fs::read_to_string(target_dir.join("daemon.json")).expect("read migrated daemon.json"),
        "{\"port\":7710}\n"
    );
    assert!(
        !target_dir.join("runs").exists(),
        "volatile runs/ directory must be skipped"
    );
    assert!(
        !target_dir.join("captaind.pid").exists(),
        "volatile *.pid files must be skipped"
    );
    assert!(
        !target_dir
            .join("shared")
            .join(mission.id.as_str())
            .join("worktrees/app/target")
            .exists(),
        "heavy Rust target/ build caches must be skipped during migration"
    );
    assert!(
        !target_dir
            .join("shared")
            .join(mission.id.as_str())
            .join("worktrees/app/node_modules")
            .exists(),
        "heavy node_modules/ caches must be skipped during migration"
    );

    let helm_store =
        CaptainStore::open(target_dir.join("helmroom.db")).expect("open migrated helmroom.db");
    let loaded = helm_store
        .get_mission(&op, &mission.id)
        .expect("migrated mission exists");
    assert_eq!(loaded.captain_name, "Admiral");
    let loaded_shared = helm_store
        .read_shared_file(&op, &mission.id, "briefs/plan.md")
        .expect("read migrated shared file");
    assert_eq!(loaded_shared.content, "# Legacy Brief\n");

    let new_mission = helm_store
        .create_mission(
            &op,
            "Post-Migration Mission",
            "Must not be overwritten",
            "",
            "main",
            ProviderPlan::Codex,
        )
        .expect("create post-migration mission");
    drop(helm_store);
    drop(legacy_store);

    let second = maybe_migrate_legacy_captain_data_dir(&target_dir)
        .expect("second migration call must succeed as no-op");
    assert!(
        !second,
        "must not migrate again when helmroom.db already exists"
    );
    let reopened = CaptainStore::open(target_dir.join("helmroom.db")).expect("reopen helmroom.db");
    assert!(
        reopened.get_mission(&op, &new_mission.id).is_ok(),
        "existing helmroom.db must never be overwritten"
    );
}

#[test]
fn migration_023_skill_proposals_upgrades_from_v22_idempotently() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");

    let migrations_1_to_22: &[(i64, &str)] = &[
        (1, include_str!("../migrations/001_init.sql")),
        (2, include_str!("../migrations/002_tree_chat_workspace.sql")),
        (
            3,
            include_str!("../migrations/003_models_usage_defaults.sql"),
        ),
        (
            4,
            include_str!("../migrations/004_projects_and_accounts.sql"),
        ),
        (
            5,
            include_str!("../migrations/005_account_auth_metadata.sql"),
        ),
        (
            6,
            include_str!("../migrations/006_clean_placeholder_accounts.sql"),
        ),
        (
            7,
            include_str!("../migrations/007_remove_local_folder_accounts.sql"),
        ),
        (
            8,
            include_str!("../migrations/008_migrate_gemini_to_agy.sql"),
        ),
        (9, include_str!("../migrations/009_briefing_version.sql")),
        (10, include_str!("../migrations/010_context_tokens.sql")),
        (11, include_str!("../migrations/011_usage_buckets.sql")),
        (
            12,
            include_str!("../migrations/012_chat_routing_targets.sql"),
        ),
        (
            13,
            include_str!("../migrations/013_max_concurrent_workers.sql"),
        ),
        (
            14,
            include_str!("../migrations/014_shared_file_activity.sql"),
        ),
        (
            15,
            include_str!("../migrations/015_project_worker_defaults.sql"),
        ),
        (
            16,
            include_str!("../migrations/016_persistent_agent_runs.sql"),
        ),
        (
            17,
            include_str!("../migrations/017_account_cli_command.sql"),
        ),
        (
            18,
            include_str!("../migrations/018_repair_corrupt_context_tokens.sql"),
        ),
        (19, include_str!("../migrations/019_pins.sql")),
        (20, include_str!("../migrations/020_schedules.sql")),
        (21, include_str!("../migrations/021_skills.sql")),
        (22, include_str!("../migrations/022_chat_attachments.sql")),
    ];

    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        raw.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);",
        )
        .expect("create schema_migrations");
        for (version, sql) in migrations_1_to_22 {
            raw.execute_batch(sql).expect("apply pre-v23 migration");
            raw.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, 1700000000)",
                params![version],
            )
            .expect("record pre-v23 migration");
        }
        raw.execute(
            "INSERT INTO skills (id, workspace_id, slug, name, description, default_global, source_path, file_count, total_bytes, created_by, created_at, updated_at) VALUES ('skl-pre23', 'default', 'legacy-skill', 'Legacy Skill', 'Pre-v23 skill', 1, '', 1, 12, 'dub', 1700000000, 1700000000)",
            [],
        )
        .expect("seed pre-v23 skill");
    }

    let store = CaptainStore::open(&db_path).expect("upgrade pre-v23 db through migration 023");
    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    let existing = store
        .get_skill(&op, "legacy-skill")
        .expect("pre-v23 skill preserved");
    assert_eq!(existing.id.as_str(), "skl-pre23");

    let created_prop = store
        .create_skill_proposal(
            &op,
            &helmroom_core::skills::CreateSkillProposalRequest {
                kind: helmroom_core::skills::SkillProposalKind::UpdateSkill,
                target_skill_id: Some("legacy-skill".to_string()),
                slug: None,
                name: None,
                description: Some("Updated after v23".to_string()),
                default_global: None,
                files: vec![helmroom_core::skills::SkillProposalFileChange {
                    path: "SKILL.md".to_string(),
                    content: Some("# Legacy Skill\nUpdated.\n".to_string()),
                    executable: false,
                    delete: false,
                }],
                rationale: Some("Verify v23 upgrade".to_string()),
                mission_id: None,
                worker_id: None,
            },
        )
        .expect("create proposal on upgraded db");
    assert_eq!(
        created_prop.status,
        helmroom_core::skills::SkillProposalStatus::Pending
    );

    drop(store);
    {
        let raw = Connection::open(&db_path).expect("raw rewind");
        raw.execute("DELETE FROM schema_migrations WHERE version >= 23", [])
            .expect("rewind migration 23");
    }
    let reopened = CaptainStore::open(&db_path).expect("reopen idempotent migration 23");
    let listed = reopened
        .list_skill_proposals(
            &op,
            Some(helmroom_core::skills::SkillProposalStatus::Pending),
        )
        .expect("list proposals after idempotent reopen");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, created_prop.id);
    assert_eq!(listed[0].slug, "legacy-skill");
}

#[test]
fn pre_v24_db_upgrades_cleanly_backfills_sort_order_and_is_idempotent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");

    let migrations_1_to_23: &[(i64, &str)] = &[
        (1, include_str!("../migrations/001_init.sql")),
        (2, include_str!("../migrations/002_tree_chat_workspace.sql")),
        (
            3,
            include_str!("../migrations/003_models_usage_defaults.sql"),
        ),
        (
            4,
            include_str!("../migrations/004_projects_and_accounts.sql"),
        ),
        (
            5,
            include_str!("../migrations/005_account_auth_metadata.sql"),
        ),
        (
            6,
            include_str!("../migrations/006_clean_placeholder_accounts.sql"),
        ),
        (
            7,
            include_str!("../migrations/007_remove_local_folder_accounts.sql"),
        ),
        (
            8,
            include_str!("../migrations/008_migrate_gemini_to_agy.sql"),
        ),
        (9, include_str!("../migrations/009_briefing_version.sql")),
        (10, include_str!("../migrations/010_context_tokens.sql")),
        (11, include_str!("../migrations/011_usage_buckets.sql")),
        (
            12,
            include_str!("../migrations/012_chat_routing_targets.sql"),
        ),
        (
            13,
            include_str!("../migrations/013_max_concurrent_workers.sql"),
        ),
        (
            14,
            include_str!("../migrations/014_shared_file_activity.sql"),
        ),
        (
            15,
            include_str!("../migrations/015_project_worker_defaults.sql"),
        ),
        (
            16,
            include_str!("../migrations/016_persistent_agent_runs.sql"),
        ),
        (
            17,
            include_str!("../migrations/017_account_cli_command.sql"),
        ),
        (
            18,
            include_str!("../migrations/018_repair_corrupt_context_tokens.sql"),
        ),
        (19, include_str!("../migrations/019_pins.sql")),
        (20, include_str!("../migrations/020_schedules.sql")),
        (21, include_str!("../migrations/021_skills.sql")),
        (22, include_str!("../migrations/022_chat_attachments.sql")),
        (23, include_str!("../migrations/023_skill_proposals.sql")),
    ];

    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        raw.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);",
        )
        .expect("create schema_migrations");
        for (version, sql) in migrations_1_to_23 {
            raw.execute_batch(sql).expect("apply pre-v24 migration");
            raw.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, 1700000000)",
                params![version],
            )
            .expect("record pre-v24 migration");
        }
        raw.execute(
            "INSERT INTO missions (id, workspace_id, captain_name, captain_avatar, title, goal, repo_path, target_branch, captain_provider, captain_model, captain_reasoning, status, created_at, updated_at) VALUES ('m-first', 'default', 'First', 'nova', 'First', '', '', '', 'claude', 'claude-sonnet-4-6', 'medium', 'active', 1700000100, 1700000100)",
            [],
        )
        .expect("seed first mission");
        raw.execute(
            "INSERT INTO missions (id, workspace_id, captain_name, captain_avatar, title, goal, repo_path, target_branch, captain_provider, captain_model, captain_reasoning, status, created_at, updated_at) VALUES ('m-second', 'default', 'Second', 'nova', 'Second', '', '', '', 'claude', 'claude-sonnet-4-6', 'medium', 'active', 1700000200, 1700000200)",
            [],
        )
        .expect("seed second mission");
        raw.execute(
            "INSERT INTO missions (id, workspace_id, captain_name, captain_avatar, title, goal, repo_path, target_branch, captain_provider, captain_model, captain_reasoning, status, created_at, updated_at) VALUES ('m-third', 'default', 'Third', 'nova', 'Third', '', '', '', 'claude', 'claude-sonnet-4-6', 'medium', 'active', 1700000200, 1700000200)",
            [],
        )
        .expect("seed third mission");
        raw.execute(
            "INSERT INTO missions (id, workspace_id, captain_name, captain_avatar, title, goal, repo_path, target_branch, captain_provider, captain_model, captain_reasoning, status, created_at, updated_at) VALUES ('m-otherws', 'ws-beta', 'OtherWS', 'nova', 'OtherWS', '', '', '', 'claude', 'claude-sonnet-4-6', 'medium', 'active', 1700000050, 1700000050)",
            [],
        )
        .expect("seed other workspace mission");
        raw.execute(
            "INSERT INTO projects (id, workspace_id, name, slug, description, workspace_dir, created_at, updated_at) VALUES ('p-first', 'default', 'FirstProj', 'firstproj', '', '', 1700000100, 1700000100)",
            [],
        )
        .expect("seed first project");
        raw.execute(
            "INSERT INTO projects (id, workspace_id, name, slug, description, workspace_dir, created_at, updated_at) VALUES ('p-second', 'default', 'SecondProj', 'secondproj', '', '', 1700000200, 1700000200)",
            [],
        )
        .expect("seed second project");
        raw.execute(
            "INSERT INTO projects (id, workspace_id, name, slug, description, workspace_dir, created_at, updated_at) VALUES ('p-third', 'default', 'ThirdProj', 'thirdproj', '', '', 1700000200, 1700000200)",
            [],
        )
        .expect("seed third project");
    }

    let store = CaptainStore::open(&db_path).expect("upgrade pre-v24 db through migration 024");
    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    let missions = store
        .list_missions(&op)
        .expect("list missions after v24 upgrade");
    let ids: Vec<&str> = missions.iter().map(|m| m.id.as_str()).collect();
    let orders: Vec<i64> = missions.iter().map(|m| m.sort_order).collect();
    assert_eq!(ids, vec!["m-first", "m-second", "m-third"]);
    assert_eq!(orders, vec![0, 1, 2]);

    let projects = store
        .list_projects(&op)
        .expect("list projects after v24 upgrade");
    assert_eq!(
        projects.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        vec!["p-first", "p-second", "p-third"]
    );
    assert_eq!(
        projects.iter().map(|p| p.sort_order).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert!(projects.iter().all(|p| p.parent_project_id.is_none()));

    let other_op = Principal::operator(WorkspaceId::parse("ws-beta").expect("ws"), "dub");
    let other_missions = store
        .list_missions(&other_op)
        .expect("list other workspace missions");
    assert_eq!(other_missions.len(), 1);
    assert_eq!(other_missions[0].id.as_str(), "m-otherws");
    assert_eq!(other_missions[0].sort_order, 0);

    let reordered = store
        .reorder_missions(
            &op,
            &helmroom_core::contract::ReorderMissionsRequest {
                project_id: None,
                mission_ids: vec![
                    helmroom_core::types::MissionId::parse("m-third").expect("mid"),
                    helmroom_core::types::MissionId::parse("m-first").expect("mid"),
                    helmroom_core::types::MissionId::parse("m-second").expect("mid"),
                ],
            },
        )
        .expect("reorder upgraded missions");
    assert_eq!(
        reordered.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec!["m-third", "m-first", "m-second"]
    );

    let reordered_projs = store
        .reorder_projects(
            &op,
            &helmroom_core::contract::ReorderProjectsRequest {
                parent_project_id: None,
                project_ids: vec![
                    helmroom_core::types::ProjectId::parse("p-third").expect("pid"),
                    helmroom_core::types::ProjectId::parse("p-first").expect("pid"),
                ],
            },
        )
        .expect("reorder upgraded projects");
    assert_eq!(
        reordered_projs
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        vec!["p-third", "p-first", "p-second"]
    );
    let nested_second = store
        .update_project(
            &op,
            &helmroom_core::types::ProjectId::parse("p-second").expect("pid"),
            &helmroom_core::contract::UpdateProjectRequest {
                name: Some("Second Nested".to_string()),
                description: None,
                parent_project_id: Some(Some(
                    helmroom_core::types::ProjectId::parse("p-third").expect("pid"),
                )),
                sandbox_profile_id: None,
            },
        )
        .expect("nest upgraded project");
    assert_eq!(
        nested_second
            .parent_project_id
            .as_ref()
            .map(helmroom_core::types::ProjectId::as_str),
        Some("p-third")
    );

    drop(store);
    {
        let raw = Connection::open(&db_path).expect("raw rewind");
        raw.execute("DELETE FROM schema_migrations WHERE version >= 24", [])
            .expect("rewind migration 24");
    }
    let reopened = CaptainStore::open(&db_path).expect("reopen idempotent migration 24");
    let after_reopen = reopened
        .list_missions(&op)
        .expect("list missions after idempotent reopen");
    assert_eq!(
        after_reopen
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m-third", "m-first", "m-second"]
    );
    assert_eq!(
        after_reopen
            .iter()
            .map(|m| m.sort_order)
            .collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    let projs_after_reopen = reopened
        .list_projects(&op)
        .expect("list projects after idempotent reopen");
    let top_after: Vec<&str> = projs_after_reopen
        .iter()
        .filter(|p| p.parent_project_id.is_none())
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(top_after, vec!["p-third", "p-first"]);
    let nested_after = projs_after_reopen
        .iter()
        .find(|p| p.id.as_str() == "p-second")
        .expect("p-second preserved");
    assert_eq!(nested_after.name, "Second Nested");
    assert_eq!(
        nested_after
            .parent_project_id
            .as_ref()
            .map(helmroom_core::types::ProjectId::as_str),
        Some("p-third")
    );
}

#[test]
fn pre_v25_pins_default_to_crewmate_visible_and_migration_is_idempotent() {
    use helmroom_core::pins::{PinFilter, PinId, UpdatePinRequest};

    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");
    drop(CaptainStore::open(&db_path).expect("open store"));
    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        raw.execute_batch(
            "ALTER TABLE pins DROP COLUMN visible_to_crewmates;
             DELETE FROM schema_migrations WHERE version >= 25;
             INSERT INTO pins (id, scope, title, body, include_in_agent_context, pinned_by, created_at, updated_at)
             VALUES ('pin-legacy01', 'global', 'Legacy', 'Before visibility', 1, 'dub', 1700000000, 1700000000);",
        )
        .expect("rewind to v24 with a legacy pin");
    }

    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    let pin_id = PinId::parse("pin-legacy01").expect("pin id");
    let store = CaptainStore::open(&db_path).expect("upgrade through migration 025");
    assert!(
        store
            .get_pin(&op, &pin_id)
            .expect("legacy pin")
            .visible_to_crewmates
    );
    store
        .update_pin(
            &op,
            &pin_id,
            &UpdatePinRequest {
                visible_to_crewmates: Some(false),
                ..UpdatePinRequest::default()
            },
        )
        .expect("hide legacy pin");
    drop(store);

    {
        let raw = Connection::open(&db_path).expect("raw sqlite rewind");
        raw.execute("DELETE FROM schema_migrations WHERE version >= 25", [])
            .expect("rewind migration 25");
    }
    let reopened = CaptainStore::open(&db_path).expect("reopen idempotent migration 025");
    let captain_only = reopened
        .list_pins(
            &op,
            &PinFilter {
                visible_to_crewmates: Some(false),
                ..PinFilter::default()
            },
        )
        .expect("list captain-only pins");
    assert_eq!(captain_only.len(), 1);
    assert_eq!(captain_only[0].id, pin_id);
}

fn claude_turn(ttl_secs: Option<u32>, read_tokens: u64) -> PromptCacheTelemetry {
    PromptCacheTelemetry {
        ttl_secs,
        touched_at: None,
        read_tokens,
        write_tokens: 936,
        input_tokens: 2,
    }
}

#[test]
fn migration_027_upgrades_a_v26_database_and_keeps_existing_rows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");
    let store = CaptainStore::open(&db_path).expect("open store");
    let mission = store
        .create_mission(&op, "Nova", "Ship", "", "main", ProviderPlan::Claude)
        .expect("create mission");
    let worker = store
        .spawn_worker(&op, &mission.id, "Scout", "Look", ProviderPlan::Codex)
        .expect("spawn worker");
    store
        .set_captain_session(&ws, &mission.id, "sess-old")
        .expect("set session");
    store
        .record_node_usage(&ws, &mission.id, None, 10, 20, 0, 300, 40, Some(350))
        .expect("record usage");
    drop(store);

    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        for table in ["missions", "workers"] {
            for col in [
                "cache_ttl_secs",
                "cache_touched_at",
                "last_turn_cache_read_tokens",
                "last_turn_cache_write_tokens",
                "last_turn_input_tokens",
            ] {
                raw.execute(&format!("ALTER TABLE {table} DROP COLUMN {col}"), [])
                    .expect("drop v27 column");
            }
        }
        raw.execute("DELETE FROM schema_migrations WHERE version >= 27", [])
            .expect("rewind to v26");
    }

    let store = CaptainStore::open(&db_path).expect("upgrade v26 database");
    let upgraded = store.get_mission(&op, &mission.id).expect("mission");
    assert_eq!(upgraded.captain_session_id.as_deref(), Some("sess-old"));
    assert_eq!(upgraded.usage.cache_read_tokens, 300);
    assert_eq!(upgraded.cache_telemetry(), PromptCacheTelemetry::default());
    let upgraded_worker = store.get_worker(&op, &worker.id).expect("worker");
    assert_eq!(
        upgraded_worker.cache_telemetry(),
        PromptCacheTelemetry::default()
    );

    store
        .record_node_cache_turn(
            &ws,
            &mission.id,
            None,
            ProviderPlan::Claude,
            &upgraded.captain_model,
            claude_turn(Some(3_600), 142_670),
        )
        .expect("record after upgrade");
    drop(store);
    let reopened = CaptainStore::open(&db_path).expect("reopen");
    assert_eq!(
        reopened
            .get_mission(&op, &mission.id)
            .expect("mission")
            .cache_ttl_secs,
        Some(3_600)
    );
}

#[test]
fn cache_ttl_is_kept_only_for_claude_cache_reads() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = CaptainStore::open(tmp.path().join("captain.db")).expect("open store");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");
    let mission = store
        .create_mission(&op, "Nova", "", "", "main", ProviderPlan::Claude)
        .expect("create mission");
    let model = mission.captain_model.clone();
    let record = |turn: PromptCacheTelemetry| {
        store
            .record_node_cache_turn(&ws, &mission.id, None, ProviderPlan::Claude, &model, turn)
            .expect("record turn");
        store.get_mission(&op, &mission.id).expect("mission")
    };

    let first = record(claude_turn(Some(3_600), 0));
    assert_eq!(first.cache_ttl_secs, Some(3_600));
    assert!(first.cache_touched_at.is_some());
    assert_eq!(first.last_turn_cache_write_tokens, 936);
    assert_eq!(first.last_turn_input_tokens, 2);

    let read_only = record(claude_turn(None, 500));
    assert_eq!(read_only.cache_ttl_secs, Some(3_600), "a read refreshes it");
    assert_eq!(read_only.last_turn_cache_read_tokens, 500);
    assert_eq!(record(claude_turn(Some(300), 1)).cache_ttl_secs, Some(300));
    assert_eq!(record(claude_turn(None, 0)).cache_ttl_secs, None);

    let codex = store
        .spawn_worker(&op, &mission.id, "Scout", "Look", ProviderPlan::Codex)
        .expect("spawn codex worker");
    store
        .record_node_cache_turn(
            &ws,
            &mission.id,
            Some(&codex.id),
            ProviderPlan::Codex,
            &codex.model,
            claude_turn(Some(3_600), 500),
        )
        .expect("record codex turn");
    let codex = store.get_worker(&op, &codex.id).expect("worker");
    assert_eq!(codex.cache_ttl_secs, None, "only Claude reports a lifetime");
    assert_eq!(codex.last_turn_cache_read_tokens, 500);
    let lite = store.list_workers_lite(&op, None).expect("lite workers");
    assert_eq!(lite[0].cache_telemetry(), codex.cache_telemetry());
}

#[test]
fn losing_the_session_or_model_clears_cache_telemetry() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = CaptainStore::open(tmp.path().join("captain.db")).expect("open store");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");
    let empty = PromptCacheTelemetry::default();
    let claude = ProviderPlan::Claude;
    let effort = ReasoningEffort::High;
    let steps = [
        "clear",
        "compact",
        "provider",
        "model",
        "new session",
        "spindown",
    ];

    for step in steps {
        let mission = store
            .create_mission(&op, "Nova", "", "", "main", claude)
            .expect("create mission");
        let worker = store
            .spawn_worker(&op, &mission.id, "Scout", "Look", claude)
            .expect("spawn worker");
        let (mid, wid) = (&mission.id, &worker.id);
        store.set_captain_session(&ws, mid, "s1").expect("session");
        store
            .update_worker_session_and_log(&ws, wid, Some("s1"), None, None)
            .expect("session");
        for (target, model) in [(None, &mission.captain_model), (Some(wid), &worker.model)] {
            store
                .record_node_cache_turn(
                    &ws,
                    mid,
                    target,
                    claude,
                    model,
                    claude_turn(Some(3_600), 9),
                )
                .expect("record turn");
        }
        store.set_captain_session(&ws, mid, "s1").expect("session");
        store
            .update_worker_session_and_log(&ws, wid, Some("s1"), None, None)
            .expect("session");
        store
            .update_mission_profile(&op, mid, claude, &mission.captain_model, effort, None)
            .expect("same model");
        store
            .update_worker_profile(&op, wid, claude, &worker.model, effort, None)
            .expect("same model");
        let captain = || store.get_mission(&op, mid).expect("mission");
        let crew = || store.get_worker(&op, wid).expect("worker");
        assert_eq!(captain().cache_ttl_secs, Some(3_600), "{step}");
        assert_eq!(crew().cache_ttl_secs, Some(3_600), "{step}");

        match step {
            "clear" => {
                store.clear_captain_session(&ws, mid).expect("clear");
                store.clear_worker_session(&ws, wid).expect("clear");
            }
            "compact" => {
                for target in [None, Some(wid)] {
                    store
                        .reset_node_context_and_checkpoint(
                            &ws,
                            mid,
                            target,
                            "Context compacted",
                            "- summary",
                            300,
                            "context.compacted",
                        )
                        .expect("compact");
                }
            }
            "provider" | "model" => {
                let (plan, model) = if step == "provider" {
                    (ProviderPlan::Codex, "gpt-5.4")
                } else {
                    (claude, "claude-other-model")
                };
                store
                    .update_mission_profile(&op, mid, plan, model, effort, None)
                    .expect("switch");
                store
                    .update_worker_profile(&op, wid, plan, model, effort, None)
                    .expect("switch");
                // A turn that started before the switch must not write onto the new profile.
                store
                    .record_node_cache_turn(
                        &ws,
                        mid,
                        None,
                        claude,
                        &mission.captain_model,
                        claude_turn(Some(3_600), 9),
                    )
                    .expect("late turn");
            }
            "new session" => {
                store.set_captain_session(&ws, mid, "s2").expect("session");
                store
                    .update_worker_session_and_log(&ws, wid, Some("s2"), None, None)
                    .expect("session");
            }
            _ => {
                store.clear_captain_session(&ws, mid).expect("clear");
                store
                    .abort_worker_subtree(&op, wid, "done")
                    .expect("spindown");
            }
        }
        assert_eq!(captain().cache_telemetry(), empty, "captain after {step}");
        assert_eq!(crew().cache_telemetry(), empty, "crewmate after {step}");
    }
}

#[test]
fn crewmate_spawn_prompt_accepts_up_to_the_message_limit() {
    use helmroom_core::security::MAX_MESSAGE_BODY_BYTES;

    let tmp = tempfile::tempdir().expect("tempdir");
    let store = CaptainStore::open(tmp.path().join("captain.db")).expect("open store");
    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    let mission = store
        .create_mission(&op, "Nova", "", "", "main", ProviderPlan::Claude)
        .expect("create mission");
    let spawn = |len: usize| {
        let prompt = "x".repeat(len);
        store.spawn_worker(&op, &mission.id, "Scout", &prompt, ProviderPlan::Claude)
    };
    for len in [16_385, MAX_MESSAGE_BODY_BYTES] {
        let worker = spawn(len).expect("large prompt");
        let stored = store.get_worker(&op, &worker.id).expect("worker");
        assert_eq!(stored.prompt.len(), len);
    }
    assert!(spawn(MAX_MESSAGE_BODY_BYTES + 1).is_err());
}

type UpgradeResult<T> = Result<T, Box<dyn std::error::Error>>;

fn index_names(db_path: &std::path::Path) -> UpgradeResult<Vec<String>> {
    let raw = Connection::open(db_path)?;
    let mut stmt = raw.prepare(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND name LIKE 'idx_%' ORDER BY name",
    )?;
    let names = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(names)
}

fn backup_names(dir: &std::path::Path) -> UpgradeResult<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(dir)?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.contains(".pre-v"))
        .collect();
    names.sort();
    Ok(names)
}

fn schema_version(db_path: &std::path::Path) -> UpgradeResult<i64> {
    Ok(Connection::open(db_path)?.query_row(
        "SELECT MAX(version) FROM schema_migrations",
        [],
        |r| r.get(0),
    )?)
}

fn table_rows(db_path: &std::path::Path, table: &str) -> UpgradeResult<i64> {
    Ok(Connection::open(db_path)?
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?)
}

#[test]
fn migration_028_swaps_the_indexes_keeps_every_row_and_is_idempotent() -> UpgradeResult<()> {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");
    let store = CaptainStore::open(&db_path).expect("open store");
    let mission = store
        .create_mission(&op, "Nova", "Ship", "", "main", ProviderPlan::Claude)
        .expect("create mission");
    for i in 0..40 {
        let path = format!("docs/file-{i:02}.md");
        store
            .record_disk_file_author(&ws, &mission.id, &path, "Scout", 7, 1_700_000_000)
            .expect("record author");
        store
            .record_shared_file_read(&ws, &mission.id, &path, "Quill")
            .expect("record read");
        store
            .send_chat_message(&op, &mission.id, None, None, None, "status?")
            .expect("send chat");
    }
    drop(store);

    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        raw.execute_batch(
            "DROP INDEX idx_chat_workspace_recent;
             CREATE INDEX idx_shared_files_mission ON shared_files(workspace_id, mission_id, path ASC);
             CREATE INDEX idx_shared_file_reads_mission ON shared_file_reads(workspace_id, mission_id, path);
             DELETE FROM schema_migrations WHERE version >= 28;",
        )
        .expect("rewind to v27");
    }
    assert!(index_names(&db_path)?.contains(&"idx_shared_files_mission".to_string()));

    let store = CaptainStore::open(&db_path).expect("upgrade v27 database");
    assert_eq!(
        store
            .list_chat_messages(&op, &mission.id, None)
            .expect("list chat")
            .len(),
        40
    );
    drop(store);

    let upgraded = index_names(&db_path)?;
    assert!(!upgraded.contains(&"idx_shared_files_mission".to_string()));
    assert!(!upgraded.contains(&"idx_shared_file_reads_mission".to_string()));
    assert!(upgraded.contains(&"idx_chat_workspace_recent".to_string()));
    assert_eq!(schema_version(&db_path)?, 35);
    let recorded: i64 = Connection::open(&db_path)
        .expect("raw sqlite")
        .query_row(
            "SELECT COUNT(*) FROM shared_files f JOIN shared_file_reads r ON r.workspace_id = f.workspace_id AND r.mission_id = f.mission_id AND r.path = f.path WHERE f.updated_by = 'Scout' AND r.reader_name = 'Quill'",
            [],
            |r| r.get(0),
        )
        .expect("count recorded files");
    assert_eq!(recorded, 40);
    assert_eq!(backup_names(dir.path())?, vec!["captain.db.pre-v28.bak"]);
    let backup = dir.path().join("captain.db.pre-v28.bak");
    assert_eq!(schema_version(&backup)?, 27);
    assert_eq!(table_rows(&backup, "shared_files")?, 40);

    // why: an upgrade with nothing left to do must not write another backup or touch the indexes
    std::fs::remove_file(&backup).expect("remove backup");
    drop(CaptainStore::open(&db_path).expect("reopen at v28"));
    assert!(backup_names(dir.path())?.is_empty());
    assert_eq!(index_names(&db_path)?, upgraded);

    // why: a daemon stopped after the indexes changed but before the version was recorded runs the step again
    Connection::open(&db_path)
        .expect("raw sqlite")
        .execute("DELETE FROM schema_migrations WHERE version >= 28", [])
        .expect("forget v28");
    drop(CaptainStore::open(&db_path).expect("apply v28 a second time"));
    assert_eq!(index_names(&db_path)?, upgraded);
    assert_eq!(schema_version(&db_path)?, 35);
    assert_eq!(table_rows(&db_path, "shared_files")?, 40);
    assert_eq!(table_rows(&db_path, "shared_file_reads")?, 40);
    assert_eq!(table_rows(&db_path, "chat_messages")?, 40);
    Ok(())
}

#[test]
fn an_upgrade_over_several_versions_takes_one_backup() -> UpgradeResult<()> {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");
    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    let store = CaptainStore::open(&db_path).expect("open store");
    let mission = store
        .create_mission(&op, "Nova", "Ship", "", "main", ProviderPlan::Claude)
        .expect("create mission");
    drop(store);
    assert!(
        backup_names(dir.path())?.is_empty(),
        "a new database has nothing to back up"
    );

    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        for table in ["missions", "workers"] {
            for col in [
                "cache_ttl_secs",
                "cache_touched_at",
                "last_turn_cache_read_tokens",
                "last_turn_cache_write_tokens",
                "last_turn_input_tokens",
            ] {
                raw.execute(&format!("ALTER TABLE {table} DROP COLUMN {col}"), [])
                    .expect("drop v27 column");
            }
        }
        raw.execute("DELETE FROM schema_migrations WHERE version >= 27", [])
            .expect("rewind to v26");
    }

    let store = CaptainStore::open(&db_path).expect("upgrade v26 database");
    assert_eq!(
        store.get_mission(&op, &mission.id).expect("mission").id,
        mission.id
    );
    drop(store);
    assert_eq!(schema_version(&db_path)?, 35);
    assert_eq!(backup_names(dir.path())?, vec!["captain.db.pre-v27.bak"]);
    assert_eq!(
        schema_version(&dir.path().join("captain.db.pre-v27.bak"))?,
        26
    );
    Ok(())
}

fn table_names(db_path: &std::path::Path) -> UpgradeResult<Vec<String>> {
    let conn = Connection::open(db_path)?;
    let mut stmt =
        conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")?;
    let names = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(names)
}

fn column_names(db_path: &std::path::Path, table: &str) -> UpgradeResult<Vec<String>> {
    let conn = Connection::open(db_path)?;
    let mut stmt = conn.prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))?;
    let names = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(names)
}

#[test]
fn migration_029_adds_sandboxes_keeps_every_row_and_is_idempotent() -> UpgradeResult<()> {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");
    let store = CaptainStore::open(&db_path).expect("open store");
    let mission = store
        .create_mission(&op, "Nova", "Ship", "", "main", ProviderPlan::Claude)
        .expect("create mission");
    drop(store);

    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        raw.execute_batch(
            "DROP TABLE sandbox_instances;
             ALTER TABLE projects DROP COLUMN sandbox_profile_id;
             ALTER TABLE missions DROP COLUMN sandbox_profile_id;
             ALTER TABLE workers DROP COLUMN sandbox_profile_id;
             DROP TABLE sandbox_profiles;
             DELETE FROM schema_migrations WHERE version >= 29;",
        )
        .expect("rewind to v28");
    }
    assert_eq!(schema_version(&db_path)?, 28);
    assert!(!table_names(&db_path)?.contains(&"sandbox_profiles".to_string()));

    let store = CaptainStore::open(&db_path).expect("upgrade v28 database");
    let upgraded_mission = store.get_mission(&op, &mission.id).expect("mission");
    assert_eq!(upgraded_mission.id, mission.id);
    assert!(
        upgraded_mission.sandbox_profile_id.is_none(),
        "an upgraded Captain keeps running on the host"
    );
    assert!(
        store
            .resolve_effective_sandbox_profile(&ws, &mission.id, None)
            .expect("resolve")
            .is_none()
    );
    assert!(!store.has_any_sandbox_profile());
    drop(store);

    assert_eq!(schema_version(&db_path)?, 35);
    let tables = table_names(&db_path)?;
    assert!(tables.contains(&"sandbox_profiles".to_string()));
    assert!(tables.contains(&"sandbox_instances".to_string()));
    for table in ["projects", "missions", "workers"] {
        assert!(
            column_names(&db_path, table)?.contains(&"sandbox_profile_id".to_string()),
            "{table} gains sandbox_profile_id"
        );
    }
    let indexes = index_names(&db_path)?;
    for index in [
        "idx_sandbox_profiles_workspace",
        "idx_sandbox_instances_owner",
        "idx_sandbox_instances_profile",
        "idx_sandbox_instances_one_per_owner",
    ] {
        assert!(indexes.contains(&index.to_string()), "{index} exists");
    }
    assert_eq!(backup_names(dir.path())?, vec!["captain.db.pre-v29.bak"]);
    let backup = dir.path().join("captain.db.pre-v29.bak");
    assert_eq!(schema_version(&backup)?, 28);
    assert_eq!(table_rows(&backup, "missions")?, 1);

    // why: a daemon stopped after the tables were added but before the version was recorded runs the step again
    Connection::open(&db_path)
        .expect("raw sqlite")
        .execute("DELETE FROM schema_migrations WHERE version = 29", [])
        .expect("forget v29");
    drop(CaptainStore::open(&db_path).expect("apply v29 a second time"));
    assert_eq!(schema_version(&db_path)?, 35);
    assert_eq!(table_rows(&db_path, "missions")?, 1);
    assert_eq!(table_rows(&db_path, "sandbox_profiles")?, 0);
    Ok(())
}

fn skill_proposal_rows(db_path: &std::path::Path, columns: &str) -> UpgradeResult<Vec<String>> {
    let conn = Connection::open(db_path)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT json_array({columns}) FROM skill_proposals ORDER BY id"
    ))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

const PRE_V30_PROPOSAL_COLUMNS: &str = "id, workspace_id, kind, target_skill_id, slug, name, description, default_global, files_json, rationale, proposed_by, mission_id, worker_id, status, reviewed_by, review_note, created_at, updated_at";

#[test]
fn migration_030_rebuilds_skill_proposals_keeps_every_row_and_is_idempotent() -> UpgradeResult<()> {
    use helmroom_core::error::ErrorCode;
    use helmroom_core::skills::{
        CreateSkillProposalRequest, CreateSkillRequest, SkillProposalFileChange, SkillProposalKind,
        SkillProposalStatus,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("captain.db");
    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws.clone(), "dub");
    let other_author = Principal::operator(ws, "ana");
    let propose =
        |kind: SkillProposalKind, target: Option<&str>, name: Option<&str>, body: &str| {
            CreateSkillProposalRequest {
                kind,
                target_skill_id: target.map(String::from),
                slug: None,
                name: name.map(String::from),
                description: None,
                default_global: None,
                files: vec![SkillProposalFileChange {
                    path: "notes.md".to_string(),
                    content: Some(body.to_string()),
                    executable: false,
                    delete: false,
                }],
                rationale: Some("Seeded before v30".to_string()),
                mission_id: None,
                worker_id: None,
            }
        };

    let store = CaptainStore::open(&db_path).expect("open store");
    store
        .create_skill(
            &op,
            &CreateSkillRequest {
                slug: Some("legacy-skill".to_string()),
                name: Some("Legacy Skill".to_string()),
                description: Some("Seeded before v30".to_string()),
                skill_md: None,
                default_global: false,
                files: vec![],
            },
        )
        .expect("seed skill");
    let pending = store
        .create_skill_proposal(
            &op,
            &propose(
                SkillProposalKind::UpdateSkill,
                Some("legacy-skill"),
                None,
                "- legacy pending edit\n",
            ),
        )
        .expect("seed pending update");
    let approved = store
        .create_skill_proposal(
            &op,
            &propose(
                SkillProposalKind::CreateSkill,
                None,
                Some("Made By Proposal"),
                "- created\n",
            ),
        )
        .expect("seed create proposal");
    store
        .approve_skill_proposal(&op, approved.id.as_str(), Some("ship it"), false)
        .expect("approve seeded create");
    let rejected = store
        .create_skill_proposal(
            &op,
            &propose(
                SkillProposalKind::CreateSkill,
                None,
                Some("Turned Down"),
                "- no\n",
            ),
        )
        .expect("seed rejected proposal");
    store
        .reject_skill_proposal(&op, rejected.id.as_str(), Some("not now"))
        .expect("reject seeded proposal");
    drop(store);

    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        raw.execute_batch(&format!(
            "DROP INDEX idx_skill_proposals_workspace_status_created;
             DROP INDEX idx_skill_proposals_target_status;
             ALTER TABLE skill_proposals RENAME TO skill_proposals_at_v30;
             {}
             INSERT INTO skill_proposals ({PRE_V30_PROPOSAL_COLUMNS}) SELECT {PRE_V30_PROPOSAL_COLUMNS} FROM skill_proposals_at_v30;
             DROP TABLE skill_proposals_at_v30;
             UPDATE skills SET updated_at = 1700000000 WHERE slug = 'legacy-skill';
             UPDATE skill_proposals SET created_at = 1700000100, updated_at = 1700000100 WHERE id = '{}';
             DELETE FROM schema_migrations WHERE version >= 30;",
            include_str!("../migrations/023_skill_proposals.sql"),
            pending.id.as_str(),
        ))
        .expect("rewind to v29");
        assert!(
            raw.execute(
                "UPDATE skill_proposals SET status = 'superseded' WHERE id = ?1",
                params![rejected.id.as_str()],
            )
            .is_err(),
            "the v29 table refuses the superseded status"
        );
    }
    assert_eq!(schema_version(&db_path)?, 29);
    assert!(!column_names(&db_path, "skill_proposals")?.contains(&"base_fingerprint".to_string()));
    let before = skill_proposal_rows(&db_path, PRE_V30_PROPOSAL_COLUMNS)?;
    assert_eq!(before.len(), 3);

    let store = CaptainStore::open(&db_path).expect("upgrade v29 database");
    assert_eq!(schema_version(&db_path)?, 35);
    assert_eq!(
        skill_proposal_rows(&db_path, PRE_V30_PROPOSAL_COLUMNS)?,
        before,
        "every proposal row survives the rebuild unchanged"
    );
    let columns = column_names(&db_path, "skill_proposals")?;
    for column in [
        "base_fingerprint",
        "base_updated_at",
        "superseded_by_proposal_id",
        "outdated_by_proposal_id",
    ] {
        assert!(columns.contains(&column.to_string()), "{column} is added");
    }
    assert_eq!(
        skill_proposal_rows(
            &db_path,
            "base_fingerprint, base_updated_at, superseded_by_proposal_id, outdated_by_proposal_id"
        )?,
        vec!["[null,null,null,null]"; 3],
        "proposals from before v30 have no recorded base"
    );
    assert!(!table_names(&db_path)?.contains(&"skill_proposals_v30".to_string()));
    let indexes = index_names(&db_path)?;
    for index in [
        "idx_skill_proposals_workspace_status_created",
        "idx_skill_proposals_target_status",
    ] {
        assert!(indexes.contains(&index.to_string()), "{index} exists");
    }
    {
        let raw = Connection::open(&db_path).expect("raw sqlite");
        let (parent, on_delete): (String, String) = raw
            .query_row(
                "SELECT \"table\", on_delete FROM pragma_foreign_key_list('skill_proposals')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("the rebuilt table keeps its foreign key");
        assert_eq!(
            (parent.as_str(), on_delete.as_str()),
            ("skills", "SET NULL")
        );
        let violations: i64 = raw
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .expect("foreign key check");
        assert_eq!(violations, 0);
    }
    assert_eq!(backup_names(dir.path())?, vec!["captain.db.pre-v30.bak"]);
    let backup = dir.path().join("captain.db.pre-v30.bak");
    assert_eq!(schema_version(&backup)?, 29);
    assert_eq!(table_rows(&backup, "skill_proposals")?, 3);

    let legacy = store
        .get_skill_proposal(&op, pending.id.as_str())
        .expect("legacy pending proposal");
    assert_eq!(legacy.status, SkillProposalStatus::Pending);
    assert!(legacy.base_fingerprint.is_none());
    assert!(
        !legacy.is_stale,
        "the skill has not changed since the legacy proposal was created"
    );

    // why: a proposal from before v30 has no fingerprint, so a newer update is caught by the skill's update time
    let newer = store
        .create_skill_proposal(
            &other_author,
            &propose(
                SkillProposalKind::UpdateSkill,
                Some("legacy-skill"),
                None,
                "- newer edit\n",
            ),
        )
        .expect("another author proposes after the upgrade");
    assert!(newer.base_fingerprint.is_some());
    assert_eq!(newer.competing_pending_count, 1);
    store
        .approve_skill_proposal(&op, newer.id.as_str(), None, false)
        .expect("approve the newer update");
    let legacy = store
        .get_skill_proposal(&op, pending.id.as_str())
        .expect("legacy pending proposal");
    assert!(legacy.is_stale);
    assert!(
        legacy
            .stale_reason
            .as_deref()
            .is_some_and(|reason| reason.contains(newer.id.as_str())),
        "{:?}",
        legacy.stale_reason
    );
    let err = store
        .approve_skill_proposal(&op, pending.id.as_str(), None, false)
        .expect_err("the legacy proposal fails closed");
    assert_eq!(err.code, ErrorCode::Conflict);
    let notes_path = store.skills_dir().join("legacy-skill/notes.md");
    assert_eq!(std::fs::read(&notes_path)?, b"- newer edit\n");

    // why: the rebuilt table must accept the status the v29 table refused
    let replacement = store
        .create_skill_proposal(
            &op,
            &propose(
                SkillProposalKind::UpdateSkill,
                Some("legacy-skill"),
                None,
                "- legacy author tries again\n",
            ),
        )
        .expect("the legacy author files a newer update");
    let replaced = store
        .get_skill_proposal(&op, pending.id.as_str())
        .expect("legacy proposal after being replaced");
    assert_eq!(replaced.status, SkillProposalStatus::Superseded);
    assert_eq!(replaced.superseded_by_proposal_id, Some(replacement.id));
    drop(store);

    // why: a daemon stopped after the rebuild but before the version was recorded runs the step again, and must not blank what v30 recorded
    let v30_columns = "id, status, base_fingerprint, base_updated_at, superseded_by_proposal_id, outdated_by_proposal_id";
    let recorded = skill_proposal_rows(&db_path, v30_columns)?;
    assert_eq!(recorded.len(), 5);
    assert!(
        recorded
            .iter()
            .any(|row| row.contains(pending.id.as_str()) && row.contains(newer.id.as_str())),
        "the legacy proposal records the approval that outdated it: {recorded:?}"
    );
    Connection::open(&db_path)
        .expect("raw sqlite")
        .execute("DELETE FROM schema_migrations WHERE version = 30", [])
        .expect("forget v30");
    drop(CaptainStore::open(&db_path).expect("apply v30 a second time"));
    assert_eq!(schema_version(&db_path)?, 35);
    assert_eq!(skill_proposal_rows(&db_path, v30_columns)?, recorded);
    assert_eq!(std::fs::read(&notes_path)?, b"- newer edit\n");
    Ok(())
}

#[test]
fn migration_031_infers_legacy_and_keeps_saved_policy_on_replay() -> UpgradeResult<()> {
    use helmroom_core::{MissionSandboxPolicy, SandboxPolicyMode};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("captain.db");
    let op = Principal::operator(WorkspaceId::default_workspace(), "dub");
    let store = CaptainStore::open(&path)?;
    let mission = store.create_mission(&op, "Nova", "Ship", "", "main", ProviderPlan::Claude)?;
    drop(store);
    Connection::open(&path)?.execute_batch(
        "ALTER TABLE missions DROP COLUMN sandbox_policy_json;
        DELETE FROM schema_migrations WHERE version >= 31;",
    )?;
    let store = CaptainStore::open(&path)?;
    assert_eq!(
        store.get_mission(&op, &mission.id)?.sandbox_policy.mode,
        SandboxPolicyMode::Inherit
    );
    let saved = store.set_mission_sandbox_policy(
        &op,
        &mission.id,
        MissionSandboxPolicy {
            mode: SandboxPolicyMode::Off,
            ..Default::default()
        },
    )?;
    assert_eq!(saved.sandbox_profile_id, None);
    drop(store);
    Connection::open(&path)?.execute("DELETE FROM schema_migrations WHERE version >= 31", [])?;
    let store = CaptainStore::open(&path)?;
    assert_eq!(
        store.get_mission(&op, &mission.id)?.sandbox_policy.mode,
        SandboxPolicyMode::Off
    );
    assert_eq!(schema_version(&path)?, 35);
    Ok(())
}

#[test]
fn migration_032_progress_and_cards_upgrades_cleanly_and_cascades_on_mission_delete()
-> Result<(), Box<dyn std::error::Error>> {
    use helmroom_core::progress::{
        BannerSlot, CardKind, ChatCardPayload, MissionProgressPayload, PostChatCardRequest,
        ProgressTone, UpsertMissionProgressRequest,
    };

    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("captain.db");
    drop(CaptainStore::open(&db_path)?);

    {
        let raw = Connection::open(&db_path)?;
        raw.execute_batch(
            "DROP TABLE IF EXISTS chat_cards;
             DROP TABLE IF EXISTS mission_progress;
             DELETE FROM schema_migrations WHERE version >= 32;",
        )?;
    }

    let store = CaptainStore::open(&db_path)?;
    assert_eq!(schema_version(&db_path)?, 35);

    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws, "operator:tester");
    let mission = store.create_mission(
        &op,
        "Hillclimber",
        "Climb",
        "",
        "main",
        ProviderPlan::Claude,
    )?;

    let saved = store.upsert_mission_progress(
        &op,
        &mission.id,
        &UpsertMissionProgressRequest {
            payload: MissionProgressPayload {
                title: Some("Benchmark Climb".into()),
                our_label: Some("Remnant".into()),
                sparkline: None,
                slots: vec![BannerSlot {
                    label: "Leaderboard".into(),
                    value: "#1 of 7".into(),
                    delta: Some("+13%".into()),
                    tone: ProgressTone::Ok,
                    locked: false,
                }],
                chart: None,
                benchmark_groups: Vec::new(),
                benchmarks: Vec::new(),
                lineage: Vec::new(),
                ideas: Vec::new(),
                gaps: Vec::new(),
                learnings: Vec::new(),
                brief: None,
                research: None,
                role_profiles: Vec::new(),
                splits: Vec::new(),
            },
            paused: Some(false),
        },
    )?;
    assert_eq!(saved.payload.slots.len(), 1);

    let (card, _msg) = store.post_chat_card(
        &op,
        &mission.id,
        &PostChatCardRequest {
            room_worker_id: None,
            kind: CardKind::Notice,
            payload: ChatCardPayload {
                tone: ProgressTone::Neutral,
                compact: true,
                title: "Retired idea".into(),
                summary: Some("Logged so we will not retry it.".into()),
                badge_label: None,
                comparison: None,
                frames: Vec::new(),
                options: Vec::new(),
                technical_details: None,
                actions: Vec::new(),
            },
        },
    )?;
    let msgs = store.list_chat_messages(&op, &mission.id, None)?;
    assert!(
        msgs.iter()
            .any(|m| m.card.as_ref().is_some_and(|c| c.id == card.id))
    );

    // Deleting the mission must cascade-delete mission_progress and chat_cards rows cleanly
    store.delete_mission(&op, &mission.id)?;
    drop(store);

    let raw = Connection::open(&db_path)?;
    let prog_count: i64 =
        raw.query_row("SELECT COUNT(*) FROM mission_progress", [], |r| r.get(0))?;
    let card_count: i64 = raw.query_row("SELECT COUNT(*) FROM chat_cards", [], |r| r.get(0))?;
    assert_eq!(prog_count, 0);
    assert_eq!(card_count, 0);
    Ok(())
}

#[test]
fn migration_033_worker_roles_upgrades_cleanly_and_persists_specialist_roles()
-> Result<(), Box<dyn std::error::Error>> {
    use helmroom_core::types::WorkerRole;

    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("captain.db");
    let store = CaptainStore::open(&db_path)?;
    assert_eq!(schema_version(&db_path)?, 35);

    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws, "operator:tester");
    let mission = store.create_mission(
        &op,
        "Remnant",
        "Hillclimb",
        "",
        "main",
        ProviderPlan::Claude,
    )?;

    let general = store.spawn_worker_with_profile(
        &op,
        &mission.id,
        None,
        Some("DefaultHelper"),
        None,
        "General helper",
        "Help out",
        Some(ProviderPlan::Claude),
        None,
        None,
        None,
    )?;
    assert_eq!(general.role, WorkerRole::General);

    let reviewer = store.spawn_worker_with_role(
        &op,
        &mission.id,
        None,
        Some("ShortcutAuditor"),
        None,
        "Audit meeting.rs",
        WorkerRole::Reviewer,
        "Check for dataset shortcuts",
        Some(ProviderPlan::Claude),
        None,
        None,
        None,
    )?;
    assert_eq!(reviewer.role, WorkerRole::Reviewer);

    let fetched = store.get_worker(&op, &reviewer.id)?;
    assert_eq!(fetched.role, WorkerRole::Reviewer);
    let listed = store.list_workers_lite(&op, Some(&mission.id))?;
    assert!(
        listed
            .iter()
            .any(|w| w.id == reviewer.id && w.role == WorkerRole::Reviewer)
    );
    Ok(())
}

#[test]
fn migration_034_role_routing_is_idempotent_and_operator_owned()
-> Result<(), Box<dyn std::error::Error>> {
    use helmroom_core::progress::{
        ModelSelector, RoleEntry, RoleRouting, RoleRoutingConfig, RoleStrategy,
    };
    use helmroom_core::provider::CostTier;
    use helmroom_core::types::WorkerRole;

    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("captain.db");
    drop(CaptainStore::open(&db_path)?);

    {
        let raw = Connection::open(&db_path)?;
        raw.execute_batch(
            "DROP TABLE IF EXISTS mission_role_routing;
             DELETE FROM schema_migrations WHERE version >= 34;",
        )?;
    }

    let store = CaptainStore::open(&db_path)?;
    assert_eq!(schema_version(&db_path)?, 35);

    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws, "operator:tester");
    let mission = store.create_mission(
        &op,
        "Remnant",
        "Hillclimb",
        "",
        "main",
        ProviderPlan::Claude,
    )?;
    assert!(!mission.hillclimb_enabled);

    let cfg = RoleRoutingConfig {
        roles: vec![RoleRouting {
            role: WorkerRole::Scout,
            strategy: RoleStrategy::Cheapest,
            entries: vec![RoleEntry {
                id: "cheap-any".into(),
                selector: ModelSelector::Match {
                    providers: Vec::new(),
                    max_cost: Some(CostTier::Cheap),
                },
                effort: helmroom_core::ReasoningEffort::Low,
            }],
            avoid_author_provider: false,
        }],
        allow_any_free_models: true,
        approved_free_models: vec!["gemini-2.5-flash".into()],
    };
    assert_eq!(
        store
            .put_mission_role_routing(&op, &mission.id, &cfg)
            .unwrap_err()
            .code,
        helmroom_core::error::ErrorCode::Conflict,
        "role routing requires Hillclimb mode"
    );

    let enabled = store.enable_mission_hillclimb(&op, &mission.id)?;
    assert!(enabled.hillclimb_enabled);
    let saved = store.put_mission_role_routing(&op, &mission.id, &cfg)?;
    assert_eq!(saved.config.roles.len(), 1);
    assert!(saved.config.allow_any_free_models);
    assert_eq!(saved.config.approved_free_models.len(), 1);

    // Re-running migration 34/35 must be 100% idempotent and preserve saved config
    drop(store);
    Connection::open(&db_path)?.execute("DELETE FROM schema_migrations WHERE version >= 34", [])?;
    let reopened = CaptainStore::open(&db_path)?;
    assert_eq!(schema_version(&db_path)?, 35);
    let loaded = reopened.get_mission_role_routing(&op, &mission.id)?;
    assert_eq!(loaded.config, saved.config);
    assert!(reopened.get_mission(&op, &mission.id)?.hillclimb_enabled);
    Ok(())
}

#[test]
fn migration_035_hillclimb_mode_backfills_existing_and_is_one_way()
-> Result<(), Box<dyn std::error::Error>> {
    use helmroom_core::progress::{
        BannerSlot, MissionProgressPayload, ProgressTone, UpsertMissionProgressRequest,
    };

    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("captain.db");
    let store = CaptainStore::open(&db_path)?;
    assert_eq!(schema_version(&db_path)?, 35);

    let ws = WorkspaceId::default_workspace();
    let op = Principal::operator(ws, "operator:tester");
    let normal = store.create_mission(&op, "Ops", "Ship", "", "main", ProviderPlan::Claude)?;
    let climber = store.create_mission(&op, "Climb", "Bench", "", "main", ProviderPlan::Claude)?;
    assert!(!normal.hillclimb_enabled);
    assert!(!climber.hillclimb_enabled);

    store.upsert_mission_progress(
        &op,
        &climber.id,
        &UpsertMissionProgressRequest {
            payload: MissionProgressPayload {
                title: Some("Bench".into()),
                our_label: Some("Climb".into()),
                sparkline: None,
                slots: vec![BannerSlot {
                    label: "Score".into(),
                    value: "81%".into(),
                    delta: None,
                    tone: ProgressTone::Ok,
                    locked: false,
                }],
                chart: None,
                benchmark_groups: Vec::new(),
                benchmarks: Vec::new(),
                lineage: Vec::new(),
                ideas: Vec::new(),
                gaps: Vec::new(),
                learnings: Vec::new(),
                brief: None,
                research: None,
                role_profiles: Vec::new(),
                splits: Vec::new(),
            },
            paused: None,
        },
    )?;
    // Publishing progress permanently enables Hillclimb mode
    assert!(store.get_mission(&op, &climber.id)?.hillclimb_enabled);
    // Clearing progress must NEVER disable Hillclimb mode
    assert!(store.clear_mission_progress(&op, &climber.id)?);
    assert!(store.get_mission(&op, &climber.id)?.hillclimb_enabled);
    drop(store);

    // Rewind to v34, re-seed progress on climber, and verify v35 upgrade backfills climber only
    {
        let raw = Connection::open(&db_path)?;
        raw.execute_batch(
            "ALTER TABLE missions DROP COLUMN hillclimb_enabled;
             DELETE FROM schema_migrations WHERE version >= 35;",
        )?;
        raw.execute(
            "INSERT INTO mission_progress (mission_id, workspace_id, payload_json, paused, updated_by, updated_at)
             VALUES (?1, 'ws-default', '{}', 0, 'test', 1)",
            params![climber.id.as_str()],
        )?;
    }

    let upgraded = CaptainStore::open(&db_path)?;
    assert_eq!(schema_version(&db_path)?, 35);
    assert!(!upgraded.get_mission(&op, &normal.id)?.hillclimb_enabled);
    assert!(upgraded.get_mission(&op, &climber.id)?.hillclimb_enabled);
    Ok(())
}

#[test]
fn concurrent_chat_page_card_hydration_never_deadlocks_reader_pool()
-> Result<(), Box<dyn std::error::Error>> {
    use helmroom_core::progress::{CardKind, ChatCardPayload, PostChatCardRequest, ProgressTone};
    use std::sync::{Arc, Barrier};

    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("captain.db");
    let store = Arc::new(CaptainStore::open(&db_path)?);
    let op = Principal::operator(WorkspaceId::default_workspace(), "operator:tester");
    let mission =
        store.create_mission(&op, "Remnant", "Climb", "", "main", ProviderPlan::Claude)?;

    let (card, _msg) = store.post_chat_card(
        &op,
        &mission.id,
        &PostChatCardRequest {
            room_worker_id: None,
            kind: CardKind::Notice,
            payload: ChatCardPayload {
                tone: ProgressTone::Ok,
                compact: true,
                title: "Concurrent hydration test".into(),
                summary: Some(
                    "Must not re-acquire read_conn() while holding a reader guard.".into(),
                ),
                badge_label: None,
                comparison: None,
                frames: Vec::new(),
                options: Vec::new(),
                technical_details: None,
                actions: Vec::new(),
            },
        },
    )?;

    // 8 concurrent threads > 4-reader pool size; nested read_conn() would deadlock immediately.
    let threads = 8usize;
    let barrier = Arc::new(Barrier::new(threads));
    let mut handles = Vec::new();
    for _ in 0..threads {
        let store = Arc::clone(&store);
        let barrier = Arc::clone(&barrier);
        let op = op.clone();
        let mid = mission.id.clone();
        let expected_card_id = card.id.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            for _ in 0..25 {
                let (msgs, _has_more) = store
                    .list_chat_messages_page(&op, &mid, None, Some(50), None)
                    .expect("list chat messages page");
                assert!(
                    msgs.iter()
                        .any(|m| m.card.as_ref().is_some_and(|c| c.id == expected_card_id)),
                    "hydrated card must be present"
                );
            }
        }));
    }
    for h in handles {
        h.join().expect("reader thread completed without deadlock");
    }
    Ok(())
}
