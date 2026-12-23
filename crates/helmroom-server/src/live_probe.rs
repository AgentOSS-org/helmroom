use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use helmroom_core::clock::{Clock, SystemClock, Timestamp};
use helmroom_core::contract::LocalProfileCandidate;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::provider::{
    LiveModelInfo, ProviderPlan, ReasoningEffort, StreamUsageDelta, catalog_live_models,
    catalog_models, estimate_cost_micros, harness_allowed_efforts, supported_efforts_for,
};
use helmroom_core::types::{AccountId, ProviderAccount, UsageBucket, WorkspaceId};
use helmroom_store::{AccountProbeUpdate, CaptainStore};
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::auth_flows::{
    CODEX_OAUTH_CLIENT_ID, CODEX_OAUTH_TOKEN_URL, encode_form_urlencoded, write_secure_json_file,
};
use crate::supervisor::{resolve_cli_binary_for_plan, resolve_cli_command};

const MODEL_CACHE_TTL_SECS: u64 = 600;

#[derive(Debug, Default)]
pub struct LiveModelCache {
    inner: Mutex<Option<(Instant, Vec<LiveModelInfo>)>>,
}

impl LiveModelCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn get_fresh(&self) -> Option<Vec<LiveModelInfo>> {
        let guard = self.inner.lock();
        let (ts, models) = guard.as_ref()?;
        if ts.elapsed() < Duration::from_secs(MODEL_CACHE_TTL_SECS) {
            Some(models.clone())
        } else {
            None
        }
    }

    pub fn set(&self, models: Vec<LiveModelInfo>) {
        let mut guard = self.inner.lock();
        *guard = Some((Instant::now(), models));
    }

    pub fn invalidate(&self) {
        let mut guard = self.inner.lock();
        *guard = None;
    }
}

fn expand_home(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    if trimmed == "~"
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home);
    }
    PathBuf::from(trimmed)
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn collect_recent_jsonl_files(dir: &Path, max_age_secs: u64, limit: usize) -> Vec<PathBuf> {
    let mut found: Vec<(u64, PathBuf)> = Vec::new();
    let now = unix_now_secs();
    let cutoff = now.saturating_sub(max_age_secs);
    let mut stack = vec![dir.to_path_buf()];
    let mut dirs_visited = 0usize;
    while let Some(cur) = stack.pop() {
        dirs_visited += 1;
        if dirs_visited > 256 {
            break;
        }
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                if mtime >= cutoff {
                    found.push((mtime, path));
                }
            }
        }
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found.truncate(limit);
    found.into_iter().map(|(_, p)| p).collect()
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn pct_from_f64(raw: f64) -> u8 {
    raw.round().clamp(0.0, 100.0) as u8
}

#[allow(clippy::cast_possible_truncation)]
fn micros_i64_from_usd(usd: f64) -> i64 {
    (usd * 1_000_000.0).round() as i64
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn micros_u64_from_usd(usd: f64) -> u64 {
    (usd * 1_000_000.0).round().max(0.0) as u64
}

fn format_reset_in_secs(diff: i64) -> String {
    if diff <= 0 {
        return "soon".to_string();
    }
    let hours = diff / 3600;
    let mins = (diff % 3600) / 60;
    if hours >= 24 {
        return format!("in {}d {}h", hours / 24, hours % 24);
    }
    if hours > 0 {
        return format!("in {hours}h {mins}m");
    }
    format!("in {mins}m")
}

fn format_reset_hint(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parsed_ts = trimmed
        .parse::<i64>()
        .ok()
        .or_else(|| Timestamp::parse_rfc3339_unix_secs(trimmed));
    if let Some(ts) = parsed_ts {
        if ts <= 86_400 {
            return String::new();
        }
        let now = i64::try_from(unix_now_secs()).unwrap_or(0);
        return format_reset_in_secs(ts.saturating_sub(now));
    }
    trimmed.chars().take(24).collect()
}

fn probe_claude_local(acc: &ProviderAccount, secret: &str) -> AccountProbeUpdate {
    let base = expand_home(&acc.config_dir);
    let has_token = !secret.trim().is_empty();
    let creds = base.join(".credentials.json");
    let has_creds = creds.is_file();
    let projects_dir = base.join("projects");
    let files = collect_recent_jsonl_files(&projects_dir, 7 * 86_400, 80);
    let now = unix_now_secs();
    let cutoff_5h = now.saturating_sub(5 * 3600);

    let mut tok_5h = 0u64;
    let mut tok_7d = 0u64;
    let mut prompt_total = 0u64;
    let mut cache_read_total = 0u64;
    let mut cost_micros = 0u64;

    for path in files {
        let mtime = fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        let reader = BufReader::new(file);
        let mut by_msg_id: BTreeMap<String, (String, u64, u64, u64, u64)> = BTreeMap::new();
        let mut anon_entries: Vec<(String, u64, u64, u64, u64)> = Vec::new();
        for line in reader.lines().take(2000).flatten() {
            if !line.contains("input_tokens") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let usage = v.pointer("/message/usage").or_else(|| v.get("usage"));
            let Some(u) = usage else {
                continue;
            };
            let inp = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
            let out = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
            let cr = u
                .get("cache_read_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let cw = u
                .get("cache_creation_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if inp == 0 && out == 0 && cr == 0 && cw == 0 {
                continue;
            }
            let model_id = v
                .pointer("/message/model")
                .and_then(Value::as_str)
                .unwrap_or("claude-sonnet-4-6")
                .to_string();
            // why: Claude Code session logs emit multiple JSONL rows per assistant message as content blocks stream; deduplicating by message.id prevents multiplying local token counts
            if let Some(msg_id) = v.pointer("/message/id").and_then(Value::as_str) {
                by_msg_id
                    .entry(msg_id.to_string())
                    .and_modify(|e| {
                        e.1 = e.1.max(inp);
                        e.2 = e.2.max(out);
                        e.3 = e.3.max(cr);
                        e.4 = e.4.max(cw);
                    })
                    .or_insert((model_id, inp, out, cr, cw));
            } else {
                anon_entries.push((model_id, inp, out, cr, cw));
            }
        }
        for (model_id, inp, out, cr, cw) in by_msg_id.into_values().chain(anon_entries) {
            let sum = inp
                .saturating_add(out)
                .saturating_add(cr)
                .saturating_add(cw);
            tok_7d = tok_7d.saturating_add(sum);
            if mtime >= cutoff_5h {
                tok_5h = tok_5h.saturating_add(sum);
            }
            prompt_total = prompt_total
                .saturating_add(inp)
                .saturating_add(cr)
                .saturating_add(cw);
            cache_read_total = cache_read_total.saturating_add(cr);
            cost_micros = cost_micros.saturating_add(estimate_cost_micros(
                ProviderPlan::Claude,
                &model_id,
                inp,
                out,
                0,
                cr,
                cw,
            ));
        }
    }

    let cache_hit_pct = cache_read_total
        .saturating_mul(100)
        .checked_div(prompt_total)
        .map_or(0, |p| u8::try_from(p.min(100)).unwrap_or(100));

    let status_note = if acc.five_hour_left_pct.is_some() || acc.weekly_left_pct.is_some() {
        acc.status_note.clone()
    } else if has_token {
        "Setup token connected - click Refresh Live for 5h & weekly quota".to_string()
    } else if has_creds && tok_7d > 0 {
        "Signed in - local sessions read (Refresh Live for 5h/weekly quota)".to_string()
    } else if has_creds {
        "Signed in - click Refresh Live to read 5h & weekly quota".to_string()
    } else if !acc.cli_command.trim().is_empty() {
        format!(
            "CLI command `{}` configured (add setup token for live 5h & weekly quota)",
            acc.cli_command.trim()
        )
    } else {
        "Not signed in locally".to_string()
    };

    AccountProbeUpdate {
        five_hour_left_pct: acc.five_hour_left_pct,
        five_hour_resets_at: acc.five_hour_resets_at.clone(),
        weekly_left_pct: acc.weekly_left_pct,
        weekly_resets_at: acc.weekly_resets_at.clone(),
        credit_balance_micros: acc.credit_balance_micros,
        local_tokens_5h: tok_5h,
        local_tokens_7d: tok_7d,
        cache_hit_pct,
        estimated_cost_micros: cost_micros,
        status_note,
        usage_buckets: acc.usage_buckets.clone(),
    }
}

fn probe_codex_local(acc: &ProviderAccount) -> AccountProbeUpdate {
    let base = expand_home(&acc.config_dir);
    let has_auth = base.join("auth.json").is_file() || base.join("config.toml").is_file();
    let sessions_dir = base.join("sessions");
    let files = collect_recent_jsonl_files(&sessions_dir, 7 * 86_400, 60);
    let now = unix_now_secs();
    let cutoff_5h = now.saturating_sub(5 * 3600);

    let mut five_h_left = acc.five_hour_left_pct;
    let mut five_h_reset = acc.five_hour_resets_at.clone();
    let mut weekly_left = acc.weekly_left_pct;
    let mut weekly_reset = acc.weekly_resets_at.clone();
    let mut tok_5h = 0u64;
    let mut tok_7d = 0u64;
    let mut prompt_total = 0u64;
    let mut cache_read_total = 0u64;
    let mut cost_micros = 0u64;
    let mut found_rate_limits = false;

    for path in files {
        let mtime = fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        let reader = BufReader::new(file);
        let mut last_file_tokens = 0u64;
        let mut last_file_in = 0u64;
        let mut last_file_cr = 0u64;
        let mut last_file_out = 0u64;
        let mut last_file_reas = 0u64;

        for line in reader.lines().take(2500).flatten() {
            if !line.contains("token_count") && !line.contains("rate_limits") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let payload = v.get("payload").unwrap_or(&v);
            if !found_rate_limits && let Some(rl) = payload.get("rate_limits") {
                if let Some(p_used) = rl.pointer("/primary/used_percent").and_then(Value::as_f64) {
                    let used = pct_from_f64(p_used);
                    five_h_left = Some(100u8.saturating_sub(used));
                    if let Some(res) = rl.pointer("/primary/resets_at") {
                        five_h_reset = format_reset_hint(res.to_string().trim_matches('"'));
                    }
                    found_rate_limits = true;
                }
                if let Some(s_used) = rl
                    .pointer("/secondary/used_percent")
                    .and_then(Value::as_f64)
                {
                    let used = pct_from_f64(s_used);
                    weekly_left = Some(100u8.saturating_sub(used));
                    if let Some(res) = rl.pointer("/secondary/resets_at") {
                        weekly_reset = format_reset_hint(res.to_string().trim_matches('"'));
                    }
                    found_rate_limits = true;
                }
            }
            if let Some(u) = payload.pointer("/info/total_token_usage") {
                let inp = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                let cr = u
                    .get("cached_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let out = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                let reas = u
                    .get("reasoning_output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                // why: Codex input_tokens already includes cached_input_tokens and output_tokens already includes reasoning_output_tokens
                let tot = inp.saturating_add(out);
                if tot >= last_file_tokens {
                    last_file_tokens = tot;
                    last_file_in = inp;
                    last_file_cr = cr;
                    last_file_out = out;
                    last_file_reas = reas;
                }
            }
        }
        if last_file_tokens > 0 {
            tok_7d = tok_7d.saturating_add(last_file_tokens);
            if mtime >= cutoff_5h {
                tok_5h = tok_5h.saturating_add(last_file_tokens);
            }
            prompt_total = prompt_total.saturating_add(last_file_in);
            cache_read_total = cache_read_total.saturating_add(last_file_cr);
            let uncached_in = last_file_in.saturating_sub(last_file_cr);
            cost_micros = cost_micros.saturating_add(estimate_cost_micros(
                ProviderPlan::Codex,
                "gpt-5.4",
                uncached_in,
                last_file_out,
                last_file_reas,
                last_file_cr,
                0,
            ));
        }
    }

    let cache_hit_pct = cache_read_total
        .saturating_mul(100)
        .checked_div(prompt_total)
        .map_or(0, |p| u8::try_from(p.min(100)).unwrap_or(100));

    let status_note = if found_rate_limits {
        "Live Codex rate limits read from local sessions".to_string()
    } else if has_auth {
        "Signed in - click Refresh Live or start a Codex session".to_string()
    } else {
        "Not signed in locally".to_string()
    };

    let usage_buckets = if found_rate_limits {
        vec![
            UsageBucket {
                id: "codex-5h".to_string(),
                label: "5-hour window".to_string(),
                left_pct: five_h_left,
                resets_at: five_h_reset.clone(),
                detail: String::new(),
            },
            UsageBucket {
                id: "codex-weekly".to_string(),
                label: "Weekly window".to_string(),
                left_pct: weekly_left,
                resets_at: weekly_reset.clone(),
                detail: String::new(),
            },
        ]
    } else {
        acc.usage_buckets.clone()
    };

    AccountProbeUpdate {
        five_hour_left_pct: five_h_left,
        five_hour_resets_at: five_h_reset,
        weekly_left_pct: weekly_left,
        weekly_resets_at: weekly_reset,
        credit_balance_micros: acc.credit_balance_micros,
        local_tokens_5h: tok_5h,
        local_tokens_7d: tok_7d,
        cache_hit_pct,
        estimated_cost_micros: cost_micros,
        status_note,
        usage_buckets,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CodexRolloutUsage {
    pub total_usage: StreamUsageDelta,
    pub last_context_tokens: u64,
    pub model_context_window: Option<u64>,
}

fn find_codex_rollout_in_dir(
    dir: &Path,
    session_id: &str,
    depth: u8,
    budget: &mut usize,
) -> Option<PathBuf> {
    if depth > 4 || *budget == 0 {
        return None;
    }
    let rd = fs::read_dir(dir).ok()?;
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    // why: Codex stores rollout logs under YYYY/MM/DD/rollout-<ts>-<id>.jsonl, so reverse lexicographic order visits today's sessions first
    entries.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    for path in entries {
        if *budget == 0 {
            return None;
        }
        *budget = budget.saturating_sub(1);
        if path.is_dir() {
            if let Some(found) = find_codex_rollout_in_dir(&path, session_id, depth + 1, budget) {
                return Some(found);
            }
        } else if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.ends_with(".jsonl")
            && name.contains(session_id)
        {
            return Some(path);
        }
    }
    None
}

pub(crate) fn read_codex_rollout_usage(
    codex_home: Option<&Path>,
    session_id: &str,
) -> Option<CodexRolloutUsage> {
    let sid = session_id.trim();
    if sid.is_empty() || sid.contains('/') || sid.contains('\\') || sid.contains("..") {
        return None;
    }
    let base = codex_home
        .map(PathBuf::from)
        .unwrap_or_else(|| expand_home("~/.codex"));
    let mut budget = 2_000usize;
    let rollout_path = find_codex_rollout_in_dir(&base.join("sessions"), sid, 0, &mut budget)
        .or_else(|| {
            let mut archive_budget = 500usize;
            find_codex_rollout_in_dir(&base.join("archived_sessions"), sid, 0, &mut archive_budget)
        })?;
    let file = fs::File::open(rollout_path).ok()?;
    let reader = BufReader::new(file);
    let mut total_usage = StreamUsageDelta::default();
    let mut last_context_tokens = 0u64;
    let mut model_context_window: Option<u64> = None;

    for line in reader.lines().map_while(Result::ok) {
        if !line.contains("token_count") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let payload = v.get("payload").unwrap_or(&v);
        if payload.get("type").and_then(Value::as_str) != Some("token_count") {
            continue;
        }
        let Some(info) = payload.get("info").filter(|val| val.is_object()) else {
            continue;
        };
        if let Some(win) = info.get("model_context_window").and_then(Value::as_u64)
            && win > 0
        {
            model_context_window = Some(win);
        }
        if let Some(last) = info.get("last_token_usage") {
            let last_in = last
                .get("input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let last_out = last
                .get("output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let last_total = last
                .get("total_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let fp = last_in.saturating_add(last_out);
            let eff = if fp > 0 { fp } else { last_total };
            if eff > 0 {
                last_context_tokens = eff;
            }
        }
        if let Some(tot) = info.get("total_token_usage") {
            let raw_in = tot.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
            let cr = tot
                .get("cached_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let out = tot
                .get("output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let reas = tot
                .get("reasoning_output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let candidate = StreamUsageDelta {
                input_tokens: raw_in.saturating_sub(cr),
                output_tokens: out,
                reasoning_tokens: reas,
                cache_read_tokens: cr,
                cache_write_tokens: 0,
            };
            if !candidate.is_empty() {
                total_usage = candidate;
            }
        }
    }

    if total_usage.is_empty() && last_context_tokens == 0 {
        None
    } else {
        Some(CodexRolloutUsage {
            total_usage,
            last_context_tokens,
            model_context_window,
        })
    }
}

fn probe_generic_local(acc: &ProviderAccount, secret: &str) -> AccountProbeUpdate {
    let base = expand_home(&acc.config_dir);
    let has_secret = !secret.trim().is_empty();
    let has_gemini_oauth = acc.provider == ProviderPlan::Gemini
        && !acc.config_dir.trim().is_empty()
        && (base.join("oauth_creds.json").is_file()
            || base.join(".gemini/oauth_creds.json").is_file());

    let status_note = if acc.five_hour_left_pct.is_some()
        || acc.weekly_left_pct.is_some()
        || acc.credit_balance_micros.is_some()
    {
        acc.status_note.clone()
    } else if acc.provider == ProviderPlan::OpenRouter && has_secret {
        "API key configured - click Refresh Live for balance & models".to_string()
    } else if acc.provider == ProviderPlan::OpenCodeGo && has_secret {
        if acc.workspace_ref.is_empty() {
            "OpenCode Go workspace key configured".to_string()
        } else {
            format!("Workspace {} connected", acc.workspace_ref)
        }
    } else if acc.provider == ProviderPlan::OpenCode && has_secret {
        "OpenCode API key configured".to_string()
    } else if acc.provider == ProviderPlan::Gemini && has_secret {
        "Gemini API key configured".to_string()
    } else if has_gemini_oauth {
        if acc.workspace_ref.is_empty() {
            "Signed in with Google".to_string()
        } else {
            format!("Signed in with Google ({})", acc.workspace_ref)
        }
    } else if has_secret {
        "Connected - Not read yet".to_string()
    } else {
        "Not connected".to_string()
    };

    AccountProbeUpdate {
        five_hour_left_pct: acc.five_hour_left_pct,
        five_hour_resets_at: acc.five_hour_resets_at.clone(),
        weekly_left_pct: acc.weekly_left_pct,
        weekly_resets_at: acc.weekly_resets_at.clone(),
        credit_balance_micros: acc.credit_balance_micros,
        local_tokens_5h: acc.local_tokens_5h,
        local_tokens_7d: acc.local_tokens_7d,
        cache_hit_pct: acc.cache_hit_pct,
        estimated_cost_micros: acc.estimated_cost_micros,
        status_note,
        usage_buckets: acc.usage_buckets.clone(),
    }
}

fn probe_grok_local(acc: &ProviderAccount) -> AccountProbeUpdate {
    let base = if acc.config_dir.trim().is_empty() {
        expand_home("~/.grok")
    } else {
        expand_home(&acc.config_dir)
    };
    let has_auth = base.join("auth.json").is_file();

    let status_note = if acc.weekly_left_pct.is_some() || !acc.usage_buckets.is_empty() {
        acc.status_note.clone()
    } else if has_auth {
        "Signed in - click Refresh Live to check weekly quota".to_string()
    } else if !acc.cli_command.trim().is_empty() {
        format!(
            "CLI command `{}` configured - click Refresh Live for quota",
            acc.cli_command.trim()
        )
    } else {
        "Not signed in locally".to_string()
    };

    AccountProbeUpdate {
        five_hour_left_pct: acc.five_hour_left_pct,
        five_hour_resets_at: acc.five_hour_resets_at.clone(),
        weekly_left_pct: acc.weekly_left_pct,
        weekly_resets_at: acc.weekly_resets_at.clone(),
        credit_balance_micros: acc.credit_balance_micros,
        local_tokens_5h: acc.local_tokens_5h,
        local_tokens_7d: acc.local_tokens_7d,
        cache_hit_pct: acc.cache_hit_pct,
        estimated_cost_micros: acc.estimated_cost_micros,
        status_note,
        usage_buckets: acc.usage_buckets.clone(),
    }
}

pub fn probe_accounts_local(store: &CaptainStore, workspace_id: &WorkspaceId) {
    let Ok(rows) = store.list_account_secrets_internal(workspace_id) else {
        return;
    };
    for (acc, secret) in rows {
        let upd = match acc.provider {
            ProviderPlan::Claude => probe_claude_local(&acc, &secret),
            ProviderPlan::Codex => probe_codex_local(&acc),
            ProviderPlan::Grok => probe_grok_local(&acc),
            ProviderPlan::Gemini
            | ProviderPlan::OpenCode
            | ProviderPlan::OpenCodeGo
            | ProviderPlan::OpenRouter => probe_generic_local(&acc, &secret),
        };
        let _ = store.update_account_probe_snapshot(workspace_id, &acc.id, &upd);
    }
}

fn read_claude_oauth_token(acc: &ProviderAccount, secret: &str) -> Option<String> {
    let trimmed = secret.trim();
    if !trimmed.is_empty() {
        return Some(trimmed.to_string());
    }
    if !acc.config_dir.trim().is_empty() {
        let creds_path = expand_home(&acc.config_dir).join(".credentials.json");
        if let Ok(raw) = fs::read_to_string(creds_path)
            && let Ok(v) = serde_json::from_str::<Value>(&raw)
            && let Some(tok) = v
                .pointer("/claudeAiOauth/accessToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return Some(tok.to_string());
        }
    }
    None
}

struct CodexAuthBundle {
    path: PathBuf,
    raw: Value,
    access_token: String,
    refresh_token: Option<String>,
    account_id: Option<String>,
}

fn read_codex_auth_bundle(config_dir: &str) -> Option<CodexAuthBundle> {
    let path = expand_home(config_dir).join("auth.json");
    let raw_str = fs::read_to_string(&path).ok()?;
    let raw: Value = serde_json::from_str(&raw_str).ok()?;
    let access_token = raw
        .pointer("/tokens/access_token")
        .or_else(|| raw.get("access_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)?;
    let refresh_token = raw
        .pointer("/tokens/refresh_token")
        .or_else(|| raw.get("refresh_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let account_id = raw
        .pointer("/tokens/account_id")
        .or_else(|| raw.get("account_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    Some(CodexAuthBundle {
        path,
        raw,
        access_token,
        refresh_token,
        account_id,
    })
}

fn read_codex_oauth_creds(config_dir: &str) -> Option<(String, Option<String>)> {
    let b = read_codex_auth_bundle(config_dir)?;
    Some((b.access_token, b.account_id))
}

async fn refresh_codex_access_token(
    http: &reqwest::Client,
    token_url: &str,
    bundle: &CodexAuthBundle,
) -> Option<(String, Option<String>)> {
    let rt = bundle.refresh_token.as_deref()?;
    let body = encode_form_urlencoded(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", rt),
        ("client_id", CODEX_OAUTH_CLIENT_ID),
    ]);
    let resp = http
        .post(token_url)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(body)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val: Value = resp.json().await.ok()?;
    let new_access = val
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let new_refresh = val
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(rt)
        .to_string();
    let new_id = val
        .get("id_token")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| {
            bundle
                .raw
                .pointer("/tokens/id_token")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .unwrap_or_default();

    let updated = json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": Value::Null,
        "tokens": {
            "id_token": new_id,
            "access_token": new_access,
            "refresh_token": new_refresh,
            "account_id": bundle.account_id,
        },
        "last_refresh": SystemClock.now().to_rfc3339(),
    });
    let _ = write_secure_json_file(&bundle.path, &updated);
    Some((new_access, bundle.account_id.clone()))
}

fn parse_unified_header_pct(headers: &reqwest::header::HeaderMap, name: &str) -> Option<u8> {
    let raw = headers.get(name)?.to_str().ok()?.trim();
    let val = raw.parse::<f64>().ok()?;
    let pct_used = if val <= 1.0 { val * 100.0 } else { val };
    Some(100u8.saturating_sub(pct_from_f64(pct_used)))
}

fn parse_unified_header_reset(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(name)?.to_str().ok()?.trim();
    let formatted = format_reset_hint(raw);
    if formatted.is_empty() {
        None
    } else {
        Some(formatted)
    }
}

async fn probe_claude_unified_headers(
    http: &reqwest::Client,
    messages_url: &str,
    token: &str,
    upd: &mut AccountProbeUpdate,
) {
    let models = ["claude-haiku-4-5-20251001", "claude-3-5-haiku-20241022"];
    let mut last_status: Option<u16> = None;
    for model in models {
        let resp = http
            .post(messages_url)
            .bearer_auth(token)
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", "oauth-2025-04-20")
            .json(&json!({
                "model": model,
                "max_tokens": 1,
                "messages": [{ "role": "user", "content": "." }]
            }))
            .send()
            .await;
        let Ok(r) = resp else {
            upd.status_note = "Could not reach Anthropic API - check internet access".to_string();
            return;
        };
        let code = r.status().as_u16();
        last_status = Some(code);
        if code == 404 {
            continue;
        }
        let hdrs = r.headers().clone();
        let left_5h = parse_unified_header_pct(&hdrs, "anthropic-ratelimit-unified-5h-utilization");
        let left_7d = parse_unified_header_pct(&hdrs, "anthropic-ratelimit-unified-7d-utilization");
        if let Some(p5) = left_5h {
            upd.five_hour_left_pct = Some(p5);
            if let Some(res) =
                parse_unified_header_reset(&hdrs, "anthropic-ratelimit-unified-5h-reset")
            {
                upd.five_hour_resets_at = res;
            }
        }
        if let Some(p7) = left_7d {
            upd.weekly_left_pct = Some(p7);
            if let Some(res) =
                parse_unified_header_reset(&hdrs, "anthropic-ratelimit-unified-7d-reset")
            {
                upd.weekly_resets_at = res;
            }
        }
        if left_5h.is_some() || left_7d.is_some() {
            upd.usage_buckets = vec![
                UsageBucket {
                    id: "claude-5h".to_string(),
                    label: "5-hour session".to_string(),
                    left_pct: upd.five_hour_left_pct,
                    resets_at: upd.five_hour_resets_at.clone(),
                    detail: String::new(),
                },
                UsageBucket {
                    id: "claude-weekly".to_string(),
                    label: "7-day weekly".to_string(),
                    left_pct: upd.weekly_left_pct,
                    resets_at: upd.weekly_resets_at.clone(),
                    detail: String::new(),
                },
            ];
            upd.status_note = "Live Claude usage refreshed".to_string();
        } else if r.status().is_success() {
            upd.status_note = "Claude setup token verified & active".to_string();
        } else if code == 401 {
            upd.status_note =
                "Claude setup token invalid or expired - reconnect with a fresh setup token"
                    .to_string();
        } else if code == 429 {
            upd.status_note = "Claude rate limit active - retry shortly".to_string();
        } else {
            upd.status_note = format!("Claude usage probe returned HTTP {code}");
        }
        return;
    }
    if let Some(code) = last_status {
        upd.status_note = format!("Claude usage probe returned HTTP {code}");
    }
}

fn detect_codex_client_version() -> String {
    let Some(codex_bin) = resolve_cli_binary_for_plan(ProviderPlan::Codex) else {
        return "0.162.1".to_string();
    };
    if let Ok(output) = Command::new(&codex_bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        for word in text.split_whitespace() {
            let trimmed = word.trim_start_matches('v');
            if trimmed.split('.').count() >= 3
                && trimmed.chars().all(|c| c.is_ascii_digit() || c == '.')
            {
                return trimmed.to_string();
            }
        }
    }
    "0.162.1".to_string()
}

fn resolve_openrouter_key(_acc: &ProviderAccount, secret: &str) -> Option<String> {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[derive(Debug, Clone)]
pub struct LiveProbeEndpoints {
    pub anthropic_usage_url: String,
    pub anthropic_messages_url: String,
    pub codex_usage_url: String,
    pub codex_token_url: String,
    pub agy_binary_override: Option<PathBuf>,
    pub grok_binary_override: Option<PathBuf>,
    pub opencode_models_url: String,
    pub opencode_go_models_url: String,
    pub opencode_go_usage_url: String,
    pub openrouter_key_url: String,
    pub openrouter_auth_key_url: String,
    pub openrouter_credits_url: String,
}

impl LiveProbeEndpoints {
    #[must_use]
    pub fn production() -> Self {
        Self {
            anthropic_usage_url: "https://api.anthropic.com/api/oauth/usage".to_string(),
            anthropic_messages_url: "https://api.anthropic.com/v1/messages".to_string(),
            codex_usage_url: "https://chatgpt.com/backend-api/wham/usage".to_string(),
            codex_token_url: CODEX_OAUTH_TOKEN_URL.to_string(),
            agy_binary_override: None,
            grok_binary_override: None,
            opencode_models_url: "https://opencode.ai/inference/v1/models".to_string(),
            opencode_go_models_url: "https://opencode.ai/inference/go/v1/models".to_string(),
            opencode_go_usage_url: "https://opencode.ai/zen/go/v1/usage".to_string(),
            openrouter_key_url: "https://openrouter.ai/api/v1/key".to_string(),
            openrouter_auth_key_url: "https://openrouter.ai/api/v1/auth/key".to_string(),
            openrouter_credits_url: "https://openrouter.ai/api/v1/credits".to_string(),
        }
    }
}

pub async fn refresh_accounts_live_api(store: &CaptainStore, workspace_id: &WorkspaceId) {
    refresh_accounts_live_api_with_endpoints(
        store,
        workspace_id,
        &LiveProbeEndpoints::production(),
    )
    .await;
}

pub async fn verify_agy_cli_signed_in() -> Result<(), CaptainError> {
    let Some(bin) = resolve_cli_binary_for_plan(ProviderPlan::Gemini) else {
        return Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            "Antigravity CLI (`agy`) was not found on PATH.",
            format!(
                "Install it with `{}` (or set CAPTAIN_GEMINI_BIN / CAPTAIN_AGY_BIN).",
                ProviderPlan::Gemini.install_hint()
            ),
        ));
    };
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.args(["login", "--status"])
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(5), cmd.output()).await else {
        return Ok(());
    };
    if output.status.success() {
        return Ok(());
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .to_ascii_lowercase();
    if combined.contains("not signed in")
        || combined.contains("not logged in")
        || combined.contains("unauthenticated")
        || combined.contains("authentication required")
    {
        return Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            "Antigravity CLI (`agy`) is not signed in yet.",
            "Run `agy login` (or start `agy`) in a terminal to sign in with your Google account, then click Connect again.",
        ));
    }
    Ok(())
}

fn extract_left_pct_from_obj(obj: &Value) -> Option<u8> {
    if let Some(raw) = obj
        .get("remaining_percent")
        .or_else(|| obj.get("remaining_pct"))
        .or_else(|| obj.get("remainingPercent"))
        .or_else(|| obj.get("left_pct"))
        .or_else(|| obj.get("leftPercent"))
        .and_then(Value::as_f64)
    {
        return Some(pct_from_f64(raw));
    }
    if let Some(frac) = obj
        .get("remainingFraction")
        .or_else(|| obj.get("remaining_fraction"))
        .and_then(Value::as_f64)
    {
        let pct = if frac <= 1.0 { frac * 100.0 } else { frac };
        return Some(pct_from_f64(pct));
    }
    if let Some(used) = obj
        .get("used_percent")
        .or_else(|| obj.get("used_pct"))
        .or_else(|| obj.get("usedPercent"))
        .or_else(|| obj.get("utilization"))
        .and_then(Value::as_f64)
    {
        let used_pct = if used <= 1.0 { used * 100.0 } else { used };
        return Some(100u8.saturating_sub(pct_from_f64(used_pct)));
    }
    None
}

fn extract_reset_from_obj(obj: &Value) -> String {
    for key in [
        "resets_at",
        "reset_at",
        "resetTime",
        "reset_time",
        "resetsAt",
        "reset_in",
        "resetIn",
    ] {
        if let Some(v) = obj.get(key) {
            if let Some(s) = v.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return format_reset_hint(trimmed);
                }
            } else if let Some(ts) = v.as_i64() {
                let formatted = format_reset_hint(&ts.to_string());
                if !formatted.is_empty() {
                    return formatted;
                }
            }
        }
    }
    String::new()
}

fn apply_agy_window_entry(item: &Value, upd: &mut AccountProbeUpdate) {
    if let Some(w5) = item
        .get("five_hour")
        .or_else(|| item.get("fiveHour"))
        .or_else(|| item.get("primary_window"))
        && let Some(left) = extract_left_pct_from_obj(w5)
    {
        upd.five_hour_left_pct = Some(upd.five_hour_left_pct.map_or(left, |cur| cur.min(left)));
        let res = extract_reset_from_obj(w5);
        if !res.is_empty() {
            upd.five_hour_resets_at = res;
        }
    }
    if let Some(w7) = item
        .get("weekly")
        .or_else(|| item.get("seven_day"))
        .or_else(|| item.get("secondary_window"))
        && let Some(left) = extract_left_pct_from_obj(w7)
    {
        upd.weekly_left_pct = Some(upd.weekly_left_pct.map_or(left, |cur| cur.min(left)));
        let res = extract_reset_from_obj(w7);
        if !res.is_empty() {
            upd.weekly_resets_at = res;
        }
    }
    if let Some(left) = extract_left_pct_from_obj(item) {
        let label = [
            item.get("window"),
            item.get("period"),
            item.get("limit"),
            item.get("interval"),
            item.get("type"),
            item.get("name"),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
        let res = extract_reset_from_obj(item);
        if label.contains("5h")
            || label.contains("5-hour")
            || label.contains("5 hour")
            || label.contains("five")
            || label.contains("short")
        {
            upd.five_hour_left_pct = Some(upd.five_hour_left_pct.map_or(left, |cur| cur.min(left)));
            if !res.is_empty() {
                upd.five_hour_resets_at = res;
            }
        } else {
            upd.weekly_left_pct = Some(upd.weekly_left_pct.map_or(left, |cur| cur.min(left)));
            if !res.is_empty() {
                upd.weekly_resets_at = res;
            }
        }
    }
}

fn shorten_agy_group_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower == "gemini models" {
        return "Gemini".to_string();
    }
    if lower == "claude and gpt models" {
        return "Claude & GPT".to_string();
    }
    trimmed.to_string()
}

fn agy_window_sort_key(window: &str) -> u8 {
    let lower = window.to_ascii_lowercase();
    if lower.contains("5h") || lower.contains("five") || lower.contains("short") {
        0
    } else if lower.contains("week") || lower.contains("7d") {
        1
    } else {
        2
    }
}

fn agy_window_display_label(window: &str, fallback_name: &str) -> String {
    let lower = window.to_ascii_lowercase();
    if lower.contains("5h") || lower.contains("five") {
        return "5-hour".to_string();
    }
    if lower.contains("week") || lower.contains("7d") {
        return "Weekly".to_string();
    }
    let clean = fallback_name
        .replace("Limit Remaining", "")
        .replace("Remaining", "")
        .trim()
        .to_string();
    if clean.is_empty() {
        "Quota".to_string()
    } else {
        clean
    }
}

fn parse_agy_usage_json(val: &Value, upd: &mut AccountProbeUpdate) -> bool {
    let mut parsed_buckets: Vec<UsageBucket> = Vec::new();
    let mut gem_5h: Option<(u8, String)> = None;
    let mut gem_7d: Option<(u8, String)> = None;

    let groups_arr = val
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .or_else(|| val.pointer("/data/groups").and_then(Value::as_array))
        .or_else(|| val.get("groups").and_then(Value::as_array));

    if let Some(groups) = groups_arr {
        for (g_idx, group) in groups.iter().enumerate() {
            let group_name = group
                .get("name")
                .or_else(|| group.get("displayName"))
                .or_else(|| group.get("display_name"))
                .and_then(Value::as_str)
                .unwrap_or("Antigravity");
            let short_group = shorten_agy_group_name(group_name);
            let group_lower = group_name.to_ascii_lowercase();
            let is_gemini_group = group_lower.contains("gemini")
                || group_lower.contains("neon")
                || group_lower.contains("helium")
                || (g_idx == 0 && groups.len() == 1);
            let group_desc = group
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();

            if let Some(buckets) = group.get("buckets").and_then(Value::as_array) {
                let mut ordered: Vec<&Value> = buckets.iter().collect();
                ordered.sort_by_key(|b| {
                    let w = b
                        .get("window")
                        .or_else(|| b.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    agy_window_sort_key(w)
                });
                for b in ordered {
                    let Some(left) = extract_left_pct_from_obj(b) else {
                        continue;
                    };
                    let reset = extract_reset_from_obj(b);
                    let raw_window = b
                        .get("window")
                        .or_else(|| b.get("period"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let raw_name = b.get("name").and_then(Value::as_str).unwrap_or("");
                    let win_label = agy_window_display_label(raw_window, raw_name);
                    let bucket_id = b
                        .get("id")
                        .or_else(|| b.get("bucketId"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| {
                            format!(
                                "agy-{}-{}",
                                short_group.to_ascii_lowercase().replace(' ', "-"),
                                win_label.to_ascii_lowercase()
                            )
                        });
                    if is_gemini_group {
                        if agy_window_sort_key(if raw_window.is_empty() {
                            raw_name
                        } else {
                            raw_window
                        }) == 0
                        {
                            gem_5h = Some((left, reset.clone()));
                        } else {
                            gem_7d = Some((left, reset.clone()));
                        }
                    }
                    parsed_buckets.push(UsageBucket {
                        id: bucket_id,
                        label: format!("{short_group} · {win_label}"),
                        left_pct: Some(left),
                        resets_at: reset,
                        detail: group_desc.chars().take(120).collect(),
                    });
                }
            }
        }
    }

    if !parsed_buckets.is_empty() {
        if let Some((p5, r5)) = gem_5h {
            upd.five_hour_left_pct = Some(p5);
            upd.five_hour_resets_at = r5;
        }
        if let Some((p7, r7)) = gem_7d {
            upd.weekly_left_pct = Some(p7);
            upd.weekly_resets_at = r7;
        }
        upd.usage_buckets = parsed_buckets;
        return true;
    }

    if let Some(p5) = val
        .get("five_hour_left_pct")
        .and_then(Value::as_f64)
        .map(pct_from_f64)
    {
        upd.five_hour_left_pct = Some(p5);
    }
    if let Some(p7) = val
        .get("weekly_left_pct")
        .and_then(Value::as_f64)
        .map(pct_from_f64)
    {
        upd.weekly_left_pct = Some(p7);
    }
    apply_agy_window_entry(val, upd);

    let items = val
        .as_array()
        .or_else(|| val.get("quotas").and_then(Value::as_array))
        .or_else(|| val.get("limits").and_then(Value::as_array))
        .or_else(|| val.get("pools").and_then(Value::as_array))
        .or_else(|| val.get("models").and_then(Value::as_array))
        .or_else(|| val.get("buckets").and_then(Value::as_array));

    if let Some(arr) = items {
        let mut group_buckets: Vec<UsageBucket> = Vec::new();
        for entry in arr {
            let group_label = entry
                .get("group")
                .or_else(|| entry.get("pool"))
                .or_else(|| entry.get("name"))
                .and_then(Value::as_str)
                .map(shorten_agy_group_name)
                .unwrap_or_else(|| "Gemini".to_string());
            if let Some(w5) = entry
                .get("five_hour")
                .or_else(|| entry.get("fiveHour"))
                .or_else(|| entry.get("primary_window"))
                && let Some(left) = extract_left_pct_from_obj(w5)
            {
                group_buckets.push(UsageBucket {
                    id: format!(
                        "agy-{}-5h",
                        group_label.to_ascii_lowercase().replace(' ', "-")
                    ),
                    label: format!("{group_label} · 5-hour"),
                    left_pct: Some(left),
                    resets_at: extract_reset_from_obj(w5),
                    detail: String::new(),
                });
            }
            if let Some(w7) = entry
                .get("weekly")
                .or_else(|| entry.get("seven_day"))
                .or_else(|| entry.get("secondary_window"))
                && let Some(left) = extract_left_pct_from_obj(w7)
            {
                group_buckets.push(UsageBucket {
                    id: format!(
                        "agy-{}-weekly",
                        group_label.to_ascii_lowercase().replace(' ', "-")
                    ),
                    label: format!("{group_label} · Weekly"),
                    left_pct: Some(left),
                    resets_at: extract_reset_from_obj(w7),
                    detail: String::new(),
                });
            }
        }
        let gemini_only: Vec<&Value> = arr
            .iter()
            .filter(|entry| {
                let tag = [
                    entry.get("group"),
                    entry.get("pool"),
                    entry.get("model_group"),
                    entry.get("modelGroup"),
                    entry.get("model"),
                    entry.get("modelId"),
                    entry.get("name"),
                ]
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase();
                tag.contains("gemini") || tag.contains("neon") || tag.contains("helium")
            })
            .collect();
        let target: Vec<&Value> = if gemini_only.is_empty() {
            arr.iter().collect()
        } else {
            gemini_only
        };
        for entry in target {
            apply_agy_window_entry(entry, upd);
        }
        if !group_buckets.is_empty() {
            upd.usage_buckets = group_buckets;
        }
    }
    if upd.usage_buckets.is_empty()
        && (upd.five_hour_left_pct.is_some() || upd.weekly_left_pct.is_some())
    {
        upd.usage_buckets = vec![
            UsageBucket {
                id: "agy-gemini-5h".to_string(),
                label: "Gemini · 5-hour".to_string(),
                left_pct: upd.five_hour_left_pct,
                resets_at: upd.five_hour_resets_at.clone(),
                detail: String::new(),
            },
            UsageBucket {
                id: "agy-gemini-weekly".to_string(),
                label: "Gemini · Weekly".to_string(),
                left_pct: upd.weekly_left_pct,
                resets_at: upd.weekly_resets_at.clone(),
                detail: String::new(),
            },
        ];
    }
    upd.five_hour_left_pct.is_some()
        || upd.weekly_left_pct.is_some()
        || !upd.usage_buckets.is_empty()
}

fn extract_json_value_from_stdout(stdout_str: &str) -> Option<Value> {
    serde_json::from_str::<Value>(stdout_str.trim())
        .ok()
        .or_else(|| {
            stdout_str
                .lines()
                .map(str::trim)
                .find(|l| l.starts_with('{') || l.starts_with('['))
                .and_then(|l| serde_json::from_str::<Value>(l).ok())
        })
}

async fn run_agy_probe_args(bin: &Path, args: &[&str]) -> Option<(String, String)> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(7), cmd.output())
        .await
        .ok()?
        .ok()?;
    Some((
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    ))
}

async fn probe_agy_cli_usage(override_bin: Option<&Path>, upd: &mut AccountProbeUpdate) {
    let Some(bin) = override_bin
        .map(Path::to_path_buf)
        .or_else(|| resolve_cli_binary_for_plan(ProviderPlan::Gemini))
    else {
        upd.status_note = format!(
            "Antigravity CLI (agy) not found - install with `{}`",
            ProviderPlan::Gemini.install_hint()
        );
        return;
    };

    let mut last_combined = String::new();
    for args in [
        &["usage", "--json"][..],
        &["-p", "/usage", "--output-format", "json"][..],
    ] {
        if let Some((stdout_str, stderr_str)) = run_agy_probe_args(&bin, args).await {
            if let Some(val) = extract_json_value_from_stdout(&stdout_str)
                && parse_agy_usage_json(&val, upd)
            {
                upd.status_note = "Live Antigravity (agy) quota refreshed".to_string();
                return;
            }
            last_combined = format!("{stdout_str}\n{stderr_str}").to_ascii_lowercase();
        }
    }

    if last_combined.contains("authentication required")
        || last_combined.contains("not signed in")
        || last_combined.contains("not logged in")
        || last_combined.contains("unauthenticated")
    {
        upd.status_note =
            "Antigravity CLI not signed in - run `agy` in a terminal to sign in".to_string();
    } else {
        upd.status_note =
            "Connected via Antigravity CLI (agy) - click Refresh Live to check quota".to_string();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrokWhoamiInfo {
    pub email: String,
    pub first_name: String,
}

#[must_use]
pub fn parse_grok_whoami_json(val: &Value) -> Option<GrokWhoamiInfo> {
    let is_auth = val
        .get("isAuthenticated")
        .or_else(|| val.get("is_authenticated"))
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            val.get("status")
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("authenticated"))
        });
    if !is_auth {
        return None;
    }
    let user_info = val.get("userInfo").or_else(|| val.get("user_info"));
    let email = user_info
        .and_then(|u| u.get("email"))
        .or_else(|| val.get("email"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let first_name = user_info
        .and_then(|u| u.get("firstName").or_else(|| u.get("first_name")))
        .or_else(|| val.get("firstName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    Some(GrokWhoamiInfo { email, first_name })
}

pub fn parse_grok_usage_json(val: &Value, upd: &mut AccountProbeUpdate) -> bool {
    let Some(used_percent) = val
        .get("usedPercent")
        .or_else(|| val.get("used_percent"))
        .and_then(Value::as_f64)
    else {
        return false;
    };
    // why: Grok Build reports usedPercent directly on a 0..100 percentage scale (for example 0.021 means 0.021% used)
    let left = pct_from_f64((100.0 - used_percent).clamp(0.0, 100.0));
    let resets_at = val
        .get("resetsAt")
        .or_else(|| val.get("resets_at"))
        .and_then(Value::as_str)
        .map(format_reset_hint)
        .unwrap_or_default();
    let plan = val
        .get("plan")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    upd.weekly_left_pct = Some(left);
    upd.weekly_resets_at = resets_at.clone();
    upd.usage_buckets = vec![UsageBucket {
        id: "grok-weekly".to_string(),
        label: "7-day weekly".to_string(),
        left_pct: Some(left),
        resets_at,
        detail: plan,
    }];
    true
}

async fn run_grok_cli_args(
    bin: &Path,
    grok_home: Option<&Path>,
    args: &[&str],
) -> Option<(bool, String, String)> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(home) = grok_home {
        cmd.env("GROK_HOME", home);
    } else {
        cmd.env_remove("GROK_HOME");
    }
    let output = tokio::time::timeout(Duration::from_secs(7), cmd.output())
        .await
        .ok()?
        .ok()?;
    Some((
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    ))
}

pub async fn probe_grok_whoami(
    override_bin: Option<&Path>,
    grok_home: Option<&Path>,
) -> Result<GrokWhoamiInfo, CaptainError> {
    let Some(bin) = override_bin
        .map(Path::to_path_buf)
        .or_else(|| resolve_cli_binary_for_plan(ProviderPlan::Grok))
    else {
        return Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            "Grok Build CLI (`grok`) was not found.",
            format!(
                "Install it with `{}` (or set HELMROOM_GROK_BIN).",
                ProviderPlan::Grok.install_hint()
            ),
        ));
    };
    if let Some((_ok, stdout_str, stderr_str)) =
        run_grok_cli_args(&bin, grok_home, &["whoami", "--format", "json"]).await
    {
        if let Some(val) = extract_json_value_from_stdout(&stdout_str) {
            if let Some(info) = parse_grok_whoami_json(&val) {
                return Ok(info);
            }
            return Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                "Grok Build CLI is not signed in yet.",
                "Run `grok login` (or use Browser OAuth / Device Auth in Settings -> Plans & Usage) to authenticate.",
            ));
        }
        let combined = format!("{stdout_str}\n{stderr_str}").to_ascii_lowercase();
        if combined.contains("not signed in")
            || combined.contains("not logged in")
            || combined.contains("unauthenticated")
        {
            return Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                "Grok Build CLI is not signed in yet.",
                "Run `grok login` (or use Browser OAuth / Device Auth in Settings -> Plans & Usage) to authenticate.",
            ));
        }
    }
    let auth_dir = grok_home
        .map(Path::to_path_buf)
        .unwrap_or_else(|| expand_home("~/.grok"));
    if auth_dir.join("auth.json").is_file() {
        return Ok(GrokWhoamiInfo {
            email: String::new(),
            first_name: String::new(),
        });
    }
    Err(CaptainError::new(
        ErrorCode::ProviderUnavailable,
        "Grok Build CLI is not signed in yet.",
        "Run `grok login` or sign in via Browser OAuth / Device Auth from Settings -> Plans & Usage.",
    ))
}

pub async fn detect_local_grok_candidate(
    store: &CaptainStore,
    workspace_id: &WorkspaceId,
) -> Option<LocalProfileCandidate> {
    let default_dir = expand_home("~/.grok");
    let has_auth_file = default_dir.join("auth.json").is_file();
    let whoami = if let Some(bin) = resolve_cli_binary_for_plan(ProviderPlan::Grok) {
        run_grok_cli_args(&bin, None, &["whoami", "--format", "json"])
            .await
            .and_then(|(_, stdout_str, _)| extract_json_value_from_stdout(&stdout_str))
            .and_then(|val| parse_grok_whoami_json(&val))
    } else {
        None
    };
    if !has_auth_file && whoami.is_none() {
        return None;
    }
    let already_connected = store
        .list_provider_accounts(workspace_id, Some(ProviderPlan::Grok))
        .ok()
        .is_some_and(|list| {
            list.iter().any(|a| {
                a.config_dir.trim().is_empty()
                    || a.config_dir.trim() == "~/.grok"
                    || expand_home(&a.config_dir) == default_dir
            })
        });
    let detail = match whoami {
        Some(info) if !info.email.is_empty() => format!("Signed in as {}", info.email),
        Some(info) if !info.first_name.is_empty() => format!("Signed in as {}", info.first_name),
        _ => "Local Grok Build auth.json detected".to_string(),
    };
    Some(LocalProfileCandidate {
        provider: ProviderPlan::Grok,
        config_dir: "~/.grok".to_string(),
        detected: true,
        already_connected,
        detail,
    })
}

async fn probe_grok_cli_usage(
    acc: &ProviderAccount,
    override_bin: Option<&Path>,
    upd: &mut AccountProbeUpdate,
) {
    let custom_cmd = acc.cli_command.trim();
    let bin = override_bin
        .map(Path::to_path_buf)
        .or_else(|| {
            (!custom_cmd.is_empty())
                .then(|| resolve_cli_command(custom_cmd))
                .flatten()
        })
        .or_else(|| resolve_cli_binary_for_plan(ProviderPlan::Grok));
    let Some(bin) = bin else {
        upd.status_note = format!(
            "Grok Build CLI (grok) not found - install with `{}`",
            ProviderPlan::Grok.install_hint()
        );
        return;
    };
    let grok_home = (!acc.config_dir.trim().is_empty()).then(|| expand_home(&acc.config_dir));
    if let Some((_ok, stdout_str, stderr_str)) =
        run_grok_cli_args(&bin, grok_home.as_deref(), &["usage", "--json"]).await
    {
        if let Some(val) = extract_json_value_from_stdout(&stdout_str)
            && parse_grok_usage_json(&val, upd)
        {
            upd.status_note = "Live Grok Build quota refreshed".to_string();
            return;
        }
        let combined = format!("{stdout_str}\n{stderr_str}").to_ascii_lowercase();
        if combined.contains("not signed in")
            || combined.contains("not logged in")
            || combined.contains("unauthenticated")
        {
            upd.status_note =
                "Grok Build CLI not signed in - run `grok login` to authenticate".to_string();
            return;
        }
    }
    upd.status_note =
        "Connected via Grok Build CLI - click Refresh Live to check weekly quota".to_string();
}

#[allow(clippy::too_many_lines)]
async fn probe_single_account_live(
    acc: ProviderAccount,
    secret: String,
    http: reqwest::Client,
    endpoints: LiveProbeEndpoints,
) -> (AccountId, AccountProbeUpdate) {
    let acc_id = acc.id.clone();
    let acc_for_local = acc.clone();
    let secret_for_local = secret.clone();
    let mut upd = tokio::task::spawn_blocking(move || match acc_for_local.provider {
        ProviderPlan::Claude => probe_claude_local(&acc_for_local, &secret_for_local),
        ProviderPlan::Codex => probe_codex_local(&acc_for_local),
        ProviderPlan::Grok => probe_grok_local(&acc_for_local),
        ProviderPlan::Gemini
        | ProviderPlan::OpenCode
        | ProviderPlan::OpenCodeGo
        | ProviderPlan::OpenRouter => probe_generic_local(&acc_for_local, &secret_for_local),
    })
    .await
    .unwrap_or_else(|_| probe_generic_local(&acc, &secret));

    if !acc.enabled {
        return (acc_id, upd);
    }

    match acc.provider {
        ProviderPlan::Claude => {
            let Some(token) = read_claude_oauth_token(&acc, &secret) else {
                upd.status_note =
                    "No Claude setup token found in this seat - reconnect with a setup token"
                        .to_string();
                return (acc_id, upd);
            };
            match http
                .get(&endpoints.anthropic_usage_url)
                .bearer_auth(&token)
                .header("anthropic-beta", "oauth-2025-04-20")
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    if let Ok(val) = resp.json::<Value>().await {
                        let mut buckets = Vec::new();
                        if let Some(u5) = val
                            .pointer("/five_hour/utilization")
                            .and_then(Value::as_f64)
                        {
                            let used = pct_from_f64(u5);
                            let left = 100u8.saturating_sub(used);
                            upd.five_hour_left_pct = Some(left);
                            upd.five_hour_resets_at = val
                                .pointer("/five_hour/resets_at")
                                .and_then(Value::as_str)
                                .map(format_reset_hint)
                                .unwrap_or_default();
                            buckets.push(UsageBucket {
                                id: "claude-5h".to_string(),
                                label: "5-hour session".to_string(),
                                left_pct: Some(left),
                                resets_at: upd.five_hour_resets_at.clone(),
                                detail: String::new(),
                            });
                        }
                        if let Some(u7) = val
                            .pointer("/seven_day/utilization")
                            .and_then(Value::as_f64)
                        {
                            let used = pct_from_f64(u7);
                            let left = 100u8.saturating_sub(used);
                            upd.weekly_left_pct = Some(left);
                            upd.weekly_resets_at = val
                                .pointer("/seven_day/resets_at")
                                .and_then(Value::as_str)
                                .map(format_reset_hint)
                                .unwrap_or_default();
                            buckets.push(UsageBucket {
                                id: "claude-weekly".to_string(),
                                label: "7-day weekly".to_string(),
                                left_pct: Some(left),
                                resets_at: upd.weekly_resets_at.clone(),
                                detail: String::new(),
                            });
                        }
                        for (ptr_key, bid, blabel) in [
                            ("seven_day_sonnet", "claude-weekly-sonnet", "7-day Sonnet"),
                            ("seven_day_opus", "claude-weekly-opus", "7-day Opus"),
                        ] {
                            if let Some(u_mod) = val
                                .pointer(&format!("/{ptr_key}/utilization"))
                                .and_then(Value::as_f64)
                            {
                                let left = 100u8.saturating_sub(pct_from_f64(u_mod));
                                let resets = val
                                    .pointer(&format!("/{ptr_key}/resets_at"))
                                    .and_then(Value::as_str)
                                    .map(format_reset_hint)
                                    .unwrap_or_default();
                                buckets.push(UsageBucket {
                                    id: bid.to_string(),
                                    label: blabel.to_string(),
                                    left_pct: Some(left),
                                    resets_at: resets,
                                    detail: String::new(),
                                });
                            }
                        }
                        if !buckets.is_empty() {
                            upd.usage_buckets = buckets;
                        }
                        upd.status_note = "Live Claude usage refreshed".to_string();
                    }
                }
                Ok(resp) if resp.status().as_u16() == 403 => {
                    probe_claude_unified_headers(
                        &http,
                        &endpoints.anthropic_messages_url,
                        &token,
                        &mut upd,
                    )
                    .await;
                }
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    upd.status_note = match code {
                        401 => {
                            "Claude token invalid or expired - reconnect with a fresh setup token"
                                .to_string()
                        }
                        429 => "Claude usage endpoint rate-limited - retry in a moment".to_string(),
                        _ => {
                            format!("Claude usage check returned HTTP {code} - verify setup token")
                        }
                    };
                }
                Err(_) => {
                    upd.status_note =
                        "Could not reach Claude usage API - check internet access".to_string();
                }
            }
        }
        ProviderPlan::Codex => {
            let Some(bundle) = read_codex_auth_bundle(&acc.config_dir) else {
                upd.status_note =
                    "No Codex auth.json found for this seat - reconnect via Device Code"
                        .to_string();
                return (acc_id, upd);
            };
            let mut token = bundle.access_token.clone();
            let mut account_id = bundle.account_id.clone();

            let mut resp = {
                let mut req = http.get(&endpoints.codex_usage_url).bearer_auth(&token);
                if let Some(ref aid) = account_id {
                    req = req.header("ChatGPT-Account-ID", aid);
                }
                req.send().await
            };

            if let Ok(ref r) = resp
                && r.status().as_u16() == 401
                && let Some((fresh_tok, fresh_aid)) =
                    refresh_codex_access_token(&http, &endpoints.codex_token_url, &bundle).await
            {
                token = fresh_tok;
                account_id = fresh_aid;
                let mut retry = http.get(&endpoints.codex_usage_url).bearer_auth(&token);
                if let Some(ref aid) = account_id {
                    retry = retry.header("ChatGPT-Account-ID", aid);
                }
                resp = retry.send().await;
            }

            match resp {
                Ok(r) if r.status().is_success() => {
                    if let Ok(val) = r.json::<Value>().await {
                        let mut buckets = Vec::new();
                        if let Some(u5) = val
                            .pointer("/rate_limit/primary_window/used_percent")
                            .and_then(Value::as_f64)
                        {
                            let used = pct_from_f64(u5);
                            let left = 100u8.saturating_sub(used);
                            upd.five_hour_left_pct = Some(left);
                            if let Some(res) = val.pointer("/rate_limit/primary_window/reset_at") {
                                upd.five_hour_resets_at =
                                    format_reset_hint(res.to_string().trim_matches('"'));
                            }
                            buckets.push(UsageBucket {
                                id: "codex-5h".to_string(),
                                label: "5-hour window".to_string(),
                                left_pct: Some(left),
                                resets_at: upd.five_hour_resets_at.clone(),
                                detail: String::new(),
                            });
                        }
                        if let Some(u7) = val
                            .pointer("/rate_limit/secondary_window/used_percent")
                            .and_then(Value::as_f64)
                        {
                            let used = pct_from_f64(u7);
                            let left = 100u8.saturating_sub(used);
                            upd.weekly_left_pct = Some(left);
                            if let Some(res) = val.pointer("/rate_limit/secondary_window/reset_at")
                            {
                                upd.weekly_resets_at =
                                    format_reset_hint(res.to_string().trim_matches('"'));
                            }
                            buckets.push(UsageBucket {
                                id: "codex-weekly".to_string(),
                                label: "Weekly window".to_string(),
                                left_pct: Some(left),
                                resets_at: upd.weekly_resets_at.clone(),
                                detail: String::new(),
                            });
                        }
                        if let Some(cr_used) = val
                            .pointer("/code_review_rate_limit/primary_window/used_percent")
                            .and_then(Value::as_f64)
                        {
                            let left = 100u8.saturating_sub(pct_from_f64(cr_used));
                            let resets = val
                                .pointer("/code_review_rate_limit/primary_window/reset_at")
                                .map(|r| format_reset_hint(r.to_string().trim_matches('"')))
                                .unwrap_or_default();
                            buckets.push(UsageBucket {
                                id: "codex-code-review".to_string(),
                                label: "Code review".to_string(),
                                left_pct: Some(left),
                                resets_at: resets,
                                detail: String::new(),
                            });
                        }
                        if !buckets.is_empty() {
                            upd.usage_buckets = buckets;
                        }
                        upd.status_note = "Live Codex usage refreshed".to_string();
                    }
                }
                Ok(r) => {
                    let code = r.status().as_u16();
                    if matches!(code, 401 | 403) {
                        upd.status_note =
                            "Codex OAuth session expired - reconnect via Device Code".to_string();
                    } else if code == 429 {
                        upd.status_note =
                            "Codex usage endpoint rate-limited - retry shortly".to_string();
                    }
                }
                Err(_) => {
                    upd.status_note =
                        "Could not reach ChatGPT usage API - check internet access".to_string();
                }
            }
        }
        ProviderPlan::Gemini => {
            probe_agy_cli_usage(endpoints.agy_binary_override.as_deref(), &mut upd).await;
        }
        ProviderPlan::Grok => {
            probe_grok_cli_usage(&acc, endpoints.grok_binary_override.as_deref(), &mut upd).await;
        }
        ProviderPlan::OpenCode => {
            let key = secret.trim();
            if key.is_empty() {
                return (acc_id, upd);
            }
            match http
                .get(&endpoints.opencode_models_url)
                .bearer_auth(key)
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let count = resp
                        .json::<Value>()
                        .await
                        .ok()
                        .and_then(|v| v.get("data").and_then(Value::as_array).map(Vec::len))
                        .unwrap_or(0);
                    let note = if count > 0 {
                        format!("OpenCode key verified ({count} models)")
                    } else {
                        "OpenCode key verified".to_string()
                    };
                    upd.usage_buckets = vec![UsageBucket {
                        id: "opencode-credits".to_string(),
                        label: "Console credits".to_string(),
                        left_pct: None,
                        resets_at: String::new(),
                        detail: format!("Pay-as-you-go · {note}"),
                    }];
                    upd.status_note = note;
                }
                Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => {
                    upd.status_note =
                        "OpenCode key rejected - check API key at opencode.ai/console".to_string();
                }
                _ => {}
            }
        }
        ProviderPlan::OpenCodeGo => {
            let key = secret.trim();
            if key.is_empty() {
                return (acc_id, upd);
            }
            let mut got_go_usage = false;
            let usage_resp = match http
                .get(&endpoints.opencode_go_usage_url)
                .bearer_auth(key)
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => Some(r),
                _ if endpoints.opencode_go_usage_url == "https://opencode.ai/zen/go/v1/usage" => {
                    http.get("https://opencode.ai/inference/go/v1/usage")
                        .bearer_auth(key)
                        .send()
                        .await
                        .ok()
                        .filter(|r| r.status().is_success())
                }
                _ => None,
            };
            if let Some(r) = usage_resp
                && let Ok(val) = r.json::<Value>().await
                && parse_opencode_go_usage_json(&val, &mut upd)
            {
                got_go_usage = true;
            }

            match http
                .get(&endpoints.opencode_go_models_url)
                .bearer_auth(key)
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let count = resp
                        .json::<Value>()
                        .await
                        .ok()
                        .and_then(|v| v.get("data").and_then(Value::as_array).map(Vec::len))
                        .unwrap_or(0);
                    upd.status_note = if got_go_usage {
                        if acc.workspace_ref.is_empty() {
                            format!("Live OpenCode Go usage refreshed ({count} models)")
                        } else {
                            format!(
                                "Workspace {} usage refreshed ({count} models)",
                                acc.workspace_ref
                            )
                        }
                    } else if acc.workspace_ref.is_empty() {
                        format!("OpenCode Go key verified ({count} models)")
                    } else {
                        format!("Workspace {} verified ({count} models)", acc.workspace_ref)
                    };
                }
                Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => {
                    upd.status_note =
                        "OpenCode Go key rejected - verify workspace URL and key".to_string();
                }
                _ if got_go_usage => {
                    upd.status_note = "Live OpenCode Go usage refreshed".to_string();
                }
                _ => {}
            }
        }
        ProviderPlan::OpenRouter => {
            let Some(key) = resolve_openrouter_key(&acc, &secret) else {
                return (acc_id, upd);
            };
            let mut updated_any = false;
            let mut auth_rejected = false;
            let mut used_usd_opt: Option<f64> = None;
            let key_resp = match http
                .get(&endpoints.openrouter_key_url)
                .bearer_auth(&key)
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => Some(r),
                Ok(r) if matches!(r.status().as_u16(), 401 | 403) => {
                    auth_rejected = true;
                    None
                }
                _ => http
                    .get(&endpoints.openrouter_auth_key_url)
                    .bearer_auth(&key)
                    .send()
                    .await
                    .ok()
                    .filter(|r| r.status().is_success()),
            };
            if let Some(resp) = key_resp
                && let Ok(val) = resp.json::<Value>().await
                && let Some(data) = val.get("data")
            {
                let usage_usd = data.get("usage").and_then(Value::as_f64).unwrap_or(0.0);
                let limit_usd = data.get("limit").and_then(Value::as_f64);
                let rem_usd = data.get("limit_remaining").and_then(Value::as_f64);
                used_usd_opt = Some(usage_usd);
                upd.estimated_cost_micros = micros_u64_from_usd(usage_usd);
                if let Some(rem) = rem_usd {
                    upd.credit_balance_micros = Some(micros_i64_from_usd(rem));
                }
                if let (Some(lim), Some(rem)) = (limit_usd, rem_usd)
                    && lim > 0.0
                {
                    upd.weekly_left_pct = Some(pct_from_f64((rem / lim) * 100.0));
                }
                updated_any = true;
            }
            if let Ok(cred_resp) = http
                .get(&endpoints.openrouter_credits_url)
                .bearer_auth(&key)
                .send()
                .await
                && cred_resp.status().is_success()
                && let Ok(val) = cred_resp.json::<Value>().await
                && let Some(data) = val.get("data")
            {
                let total_credits = data
                    .get("total_credits")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let total_usage = data
                    .get("total_usage")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let net_rem = (total_credits - total_usage).max(0.0);
                used_usd_opt = Some(total_usage);
                if upd.credit_balance_micros.is_none() || total_credits > 0.0 {
                    upd.credit_balance_micros = Some(micros_i64_from_usd(net_rem));
                }
                if upd.weekly_left_pct.is_none() && total_credits > 0.0 {
                    upd.weekly_left_pct = Some(pct_from_f64((net_rem / total_credits) * 100.0));
                }
                updated_any = true;
            }
            if updated_any {
                let rem_str = upd.credit_balance_micros.map(|m| {
                    let cents = (m.max(0) + 5_000) / 10_000;
                    format!("${}.{:02} left", cents / 100, cents % 100)
                });
                let detail = match (rem_str, used_usd_opt) {
                    (Some(rem), Some(used)) if used > 0.0 => {
                        format!("{rem} · ${used:.2} used · Pay-as-you-go")
                    }
                    (Some(rem), _) => format!("{rem} · Pay-as-you-go"),
                    (None, Some(used)) => format!("${used:.2} used · Pay-as-you-go"),
                    (None, None) => "Pay-as-you-go".to_string(),
                };
                upd.usage_buckets = vec![UsageBucket {
                    id: "openrouter-credits".to_string(),
                    label: "Prepaid credits".to_string(),
                    left_pct: upd.weekly_left_pct,
                    resets_at: String::new(),
                    detail,
                }];
                upd.status_note = "Live OpenRouter credits & key balance refreshed".to_string();
            } else if auth_rejected {
                upd.status_note =
                    "OpenRouter API key rejected - reconnect with a valid key".to_string();
            }
        }
    }

    (acc_id, upd)
}

pub async fn refresh_accounts_live_api_with_endpoints(
    store: &CaptainStore,
    workspace_id: &WorkspaceId,
    endpoints: &LiveProbeEndpoints,
) {
    let Ok(rows) = store.list_account_secrets_internal(workspace_id) else {
        return;
    };
    let Ok(http) = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .user_agent("helmroom-daemon/0.1")
        .build()
    else {
        return;
    };

    let mut set = tokio::task::JoinSet::new();
    for (acc, secret) in rows {
        set.spawn(probe_single_account_live(
            acc,
            secret,
            http.clone(),
            endpoints.clone(),
        ));
    }
    while let Some(res) = set.join_next().await {
        if let Ok((acc_id, upd)) = res {
            let _ = store.update_account_probe_snapshot(workspace_id, &acc_id, &upd);
        }
    }
}

fn parse_opencode_go_usage_json(val: &Value, upd: &mut AccountProbeUpdate) -> bool {
    let usage = val.get("usage").unwrap_or(val);
    let specs = [
        ("rolling", "go-5h", "5-hour rolling"),
        ("weekly", "go-weekly", "Weekly"),
        ("monthly", "go-monthly", "Monthly"),
    ];
    let mut buckets = Vec::new();
    for (key, id, label) in specs {
        let Some(obj) = usage.get(key) else {
            continue;
        };
        let left_pct = obj
            .get("percent")
            .or_else(|| obj.get("usedPercent"))
            .or_else(|| obj.get("used_percent"))
            .and_then(Value::as_f64)
            .map(|used| 100u8.saturating_sub(pct_from_f64(used)))
            .or_else(|| extract_left_pct_from_obj(obj));
        let resets_at = obj
            .get("resetInSec")
            .or_else(|| obj.get("reset_in_sec"))
            .and_then(Value::as_i64)
            .map(format_reset_in_secs)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| extract_reset_from_obj(obj));
        let detail = match (
            obj.get("usageDollars").and_then(Value::as_f64),
            obj.get("limitDollars").and_then(Value::as_f64),
        ) {
            (Some(used), Some(limit)) if limit > 0.0 => format!("${used:.2} / ${limit:.2}"),
            _ => String::new(),
        };
        if key == "rolling"
            && let Some(p5) = left_pct
        {
            upd.five_hour_left_pct = Some(p5);
            upd.five_hour_resets_at = resets_at.clone();
        }
        if key == "weekly"
            && let Some(p7) = left_pct
        {
            upd.weekly_left_pct = Some(p7);
            upd.weekly_resets_at = resets_at.clone();
        }
        if left_pct.is_some() || !detail.is_empty() {
            buckets.push(UsageBucket {
                id: id.to_string(),
                label: label.to_string(),
                left_pct,
                resets_at,
                detail,
            });
        }
    }
    if buckets.is_empty() {
        return false;
    }
    upd.usage_buckets = buckets;
    true
}

fn is_runnable_agent_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    let blocked = [
        "embedding",
        "embed-",
        "-tts",
        "whisper",
        "dall-e",
        "imagen",
        "veo-",
        "-audio",
        "realtime",
        "transcribe",
        "moderation",
        "live-translate",
        "aqa",
        "robotics",
        "healthcare",
        "sora",
        "search-preview",
        "image-gen",
        "text-moderation",
    ];
    !blocked.iter().any(|b| lower.contains(b))
}

fn parse_effort_token(raw: &str) -> Option<ReasoningEffort> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => Some(ReasoningEffort::Off),
        "minimal" | "min" => Some(ReasoningEffort::Minimal),
        "low" => Some(ReasoningEffort::Low),
        "medium" | "med" | "default" => Some(ReasoningEffort::Medium),
        "high" => Some(ReasoningEffort::High),
        "xhigh" | "extra_high" | "extra-high" => Some(ReasoningEffort::Xhigh),
        "max" => Some(ReasoningEffort::Max),
        _ => None,
    }
}

fn parse_effort_values(arr: &[Value]) -> Vec<ReasoningEffort> {
    let mut out = Vec::new();
    for v in arr {
        let token = v
            .as_str()
            .or_else(|| v.get("effort").and_then(Value::as_str))
            .or_else(|| v.get("level").and_then(Value::as_str));
        if let Some(tok) = token
            && let Some(eff) = parse_effort_token(tok)
            && !out.contains(&eff)
        {
            out.push(eff);
        }
    }
    out.sort_by_key(|e| e.sort_rank());
    out
}

#[allow(clippy::too_many_arguments)]
fn push_model_with_efforts(
    out: &mut Vec<LiveModelInfo>,
    seen: &mut BTreeSet<(ProviderPlan, String)>,
    provider: ProviderPlan,
    id: &str,
    display_name: &str,
    context_window: u64,
    explicit_efforts: Option<Vec<ReasoningEffort>>,
    explicit_default: Option<ReasoningEffort>,
    source: &str,
) {
    let clean_id = id.trim().to_string();
    if clean_id.is_empty()
        || !is_runnable_agent_model(&clean_id)
        || !seen.insert((provider, clean_id.clone()))
    {
        return;
    }
    let allowed = harness_allowed_efforts(provider);
    let mut efforts: Vec<ReasoningEffort> = explicit_efforts
        .map(|list| {
            list.into_iter()
                .filter(|eff| allowed.contains(eff))
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| supported_efforts_for(provider, &clean_id));
    efforts.sort_by_key(|e| e.sort_rank());
    efforts.dedup();
    let default_effort = explicit_default
        .filter(|d| efforts.contains(d))
        .unwrap_or_else(|| {
            if efforts.contains(&ReasoningEffort::Medium) {
                ReasoningEffort::Medium
            } else {
                efforts.first().copied().unwrap_or(ReasoningEffort::Medium)
            }
        });
    let clean_name = if display_name.trim().is_empty() {
        clean_id.clone()
    } else {
        display_name.trim().to_string()
    };
    out.push(LiveModelInfo {
        id: clean_id,
        display_name: clean_name,
        provider,
        context_window: if context_window == 0 {
            200_000
        } else {
            context_window
        },
        default_effort,
        supported_efforts: efforts,
        source: source.to_string(),
    });
}

fn push_unique_model(
    out: &mut Vec<LiveModelInfo>,
    seen: &mut BTreeSet<(ProviderPlan, String)>,
    provider: ProviderPlan,
    id: &str,
    display_name: &str,
    context_window: u64,
    source: &str,
) {
    push_model_with_efforts(
        out,
        seen,
        provider,
        id,
        display_name,
        context_window,
        None,
        None,
        source,
    );
}

fn parse_codex_models_payload(
    val: &Value,
    source: &str,
    out: &mut Vec<LiveModelInfo>,
    seen: &mut BTreeSet<(ProviderPlan, String)>,
) {
    let arr = val
        .get("models")
        .or_else(|| val.get("data"))
        .and_then(Value::as_array);
    let Some(items) = arr else {
        return;
    };
    for item in items.iter().take(40) {
        if item
            .get("visibility")
            .and_then(Value::as_str)
            .is_some_and(|v| v.eq_ignore_ascii_case("hide"))
        {
            continue;
        }
        let Some(id) = item
            .get("slug")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let name = item
            .get("display_name")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(id);
        let ctx = item
            .get("context_window")
            .or_else(|| item.pointer("/limit/context"))
            .and_then(Value::as_u64)
            .unwrap_or(272_000);
        let efforts = item
            .get("supported_reasoning_levels")
            .or_else(|| item.get("reasoning_levels"))
            .and_then(Value::as_array)
            .map(|a| parse_effort_values(a));
        let default_eff = item
            .get("default_reasoning_level")
            .and_then(Value::as_str)
            .and_then(parse_effort_token);
        push_model_with_efforts(
            out,
            seen,
            ProviderPlan::Codex,
            id,
            name,
            ctx,
            efforts,
            default_eff,
            source,
        );
    }
}

fn discover_local_codex_cache(
    codex_dirs: &[PathBuf],
    out: &mut Vec<LiveModelInfo>,
    seen: &mut BTreeSet<(ProviderPlan, String)>,
) {
    for dir in codex_dirs {
        let cache_path = dir.join("models_cache.json");
        if let Ok(raw) = fs::read_to_string(cache_path)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
        {
            parse_codex_models_payload(&val, "cli", out, seen);
        }
    }
}

fn grok_model_sort_tier(id: &str) -> u8 {
    let lower = id.to_ascii_lowercase();
    if lower == "grok-4.7" {
        0
    } else if lower.starts_with("grok-") {
        1
    } else {
        2
    }
}

fn grok_catalog_display_name(id: &str) -> Option<&'static str> {
    catalog_models(ProviderPlan::Grok)
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(id))
        .map(|m| m.display_name)
}

fn extract_grok_cache_efforts(item: &Value) -> Option<Vec<ReasoningEffort>> {
    let params = item
        .get("parameterDefinitions")
        .or_else(|| item.get("parameter_definitions"))
        .and_then(Value::as_array)?;
    let allowed = harness_allowed_efforts(ProviderPlan::Grok);
    for param in params {
        let pid = param
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if pid != "reasoning_effort" && pid != "effort" {
            continue;
        }
        let values = param
            .pointer("/parameterType/enumParameter/values")
            .or_else(|| param.pointer("/parameter_type/enum_parameter/values"))
            .and_then(Value::as_array)?;
        let mut efforts = Vec::new();
        for entry in values {
            if let Some(raw) = entry
                .get("value")
                .and_then(Value::as_str)
                .or_else(|| entry.as_str())
                && let Some(eff) = parse_effort_token(raw)
                && allowed.contains(&eff)
                && !efforts.contains(&eff)
            {
                efforts.push(eff);
            }
        }
        efforts.sort_by_key(|e| e.sort_rank());
        if !efforts.is_empty() {
            return Some(efforts);
        }
    }
    None
}

#[must_use]
pub fn parse_grok_models_cache_json(val: &Value, source: &str) -> Vec<LiveModelInfo> {
    let Some(models_val) = val.get("models") else {
        return Vec::new();
    };
    let mut raw_entries: Vec<&Value> = Vec::new();
    if let Some(obj) = models_val.as_object() {
        raw_entries.extend(obj.values());
    } else if let Some(arr) = models_val.as_array() {
        raw_entries.extend(arr.iter());
    } else {
        return Vec::new();
    }

    let mut ranked: Vec<(u8, usize, LiveModelInfo)> = Vec::new();
    let mut seen: BTreeSet<(ProviderPlan, String)> = BTreeSet::new();

    for (idx, item) in raw_entries.into_iter().enumerate() {
        let supports_agent = item
            .get("supportsAgent")
            .or_else(|| item.get("supports_agent"))
            .and_then(Value::as_bool);
        if supports_agent == Some(false) {
            continue;
        }
        let Some(name) = item
            .get("name")
            .or_else(|| item.get("id"))
            .or_else(|| item.get("slug"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        else {
            continue;
        };
        let display = item
            .get("clientDisplayName")
            .or_else(|| item.get("displayName"))
            .or_else(|| item.get("display_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| grok_catalog_display_name(name))
            .unwrap_or(name);
        let ctx = item
            .get("contextTokenLimit")
            .or_else(|| item.get("context_token_limit"))
            .or_else(|| item.get("context_window"))
            .and_then(Value::as_u64)
            .unwrap_or(256_000);
        let efforts = extract_grok_cache_efforts(item);
        let default_eff = if name.to_ascii_lowercase().starts_with("grok-") {
            Some(ReasoningEffort::High)
        } else {
            None
        };
        let mut bucket = Vec::new();
        push_model_with_efforts(
            &mut bucket,
            &mut seen,
            ProviderPlan::Grok,
            name,
            display,
            ctx,
            efforts,
            default_eff,
            source,
        );
        if let Some(info) = bucket.pop() {
            let tier = grok_model_sort_tier(&info.id);
            ranked.push((tier, idx, info));
        }
    }

    ranked.sort_by_key(|(tier, idx, _)| (*tier, *idx));
    ranked.into_iter().map(|(_, _, info)| info).collect()
}

#[must_use]
pub fn parse_grok_models_cli_output(stdout: &str, source: &str) -> Vec<LiveModelInfo> {
    let mut ranked: Vec<(u8, usize, LiveModelInfo)> = Vec::new();
    let mut seen: BTreeSet<(ProviderPlan, String)> = BTreeSet::new();

    for (idx, line) in stdout.lines().enumerate() {
        let trimmed = line.trim();
        let rest = if let Some(r) = trimmed.strip_prefix("* ") {
            r
        } else if let Some(r) = trimmed.strip_prefix("- ") {
            r
        } else {
            continue;
        };
        let Some(raw_id) = rest.split_whitespace().next() else {
            continue;
        };
        let id = raw_id.trim();
        if id.is_empty() || id.eq_ignore_ascii_case("default") {
            continue;
        }
        let display = grok_catalog_display_name(id).unwrap_or(id);
        let default_eff = if id.to_ascii_lowercase().starts_with("grok-") {
            Some(ReasoningEffort::High)
        } else {
            None
        };
        let mut bucket = Vec::new();
        push_model_with_efforts(
            &mut bucket,
            &mut seen,
            ProviderPlan::Grok,
            id,
            display,
            256_000,
            None,
            default_eff,
            source,
        );
        if let Some(info) = bucket.pop() {
            let tier = grok_model_sort_tier(&info.id);
            ranked.push((tier, idx, info));
        }
    }

    ranked.sort_by_key(|(tier, idx, _)| (*tier, *idx));
    ranked.into_iter().map(|(_, _, info)| info).collect()
}

fn discover_local_grok_cache(
    grok_dirs: &[PathBuf],
    out: &mut Vec<LiveModelInfo>,
    seen: &mut BTreeSet<(ProviderPlan, String)>,
) {
    let mut dirs_to_check: Vec<PathBuf> = grok_dirs.to_vec();
    if dirs_to_check.is_empty() {
        if let Ok(env_home) = std::env::var("GROK_HOME")
            && !env_home.trim().is_empty()
        {
            dirs_to_check.push(expand_home(&env_home));
        }
        dirs_to_check.push(expand_home("~/.grok"));
    }
    for dir in dirs_to_check {
        let cache_path = dir.join("agent-host").join("models_cache.json");
        if let Ok(raw) = fs::read_to_string(&cache_path)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
        {
            for m in parse_grok_models_cache_json(&val, "cache") {
                if seen.insert((m.provider, m.id.clone())) {
                    out.push(m);
                }
            }
        }
    }
}

async fn fetch_grok_cli_models(grok_home: Option<&Path>) -> Vec<LiveModelInfo> {
    let Some(bin) = resolve_cli_binary_for_plan(ProviderPlan::Grok) else {
        return Vec::new();
    };
    let Some((ok, stdout_str, _)) = run_grok_cli_args(&bin, grok_home, &["models"]).await else {
        return Vec::new();
    };
    if !ok {
        return Vec::new();
    }
    parse_grok_models_cli_output(&stdout_str, "cli")
}

fn discover_local_config_models(
    connected: &BTreeSet<ProviderPlan>,
    codex_dirs: &[PathBuf],
    grok_dirs: &[PathBuf],
    out: &mut Vec<LiveModelInfo>,
    seen: &mut BTreeSet<(ProviderPlan, String)>,
) {
    if connected.contains(&ProviderPlan::Codex) {
        discover_local_codex_cache(codex_dirs, out, seen);
    }
    if connected.contains(&ProviderPlan::Grok) {
        discover_local_grok_cache(grok_dirs, out, seen);
    }
}

pub fn discover_live_models_sync() -> Vec<LiveModelInfo> {
    let connected: BTreeSet<ProviderPlan> = ProviderPlan::ALL.into_iter().collect();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    discover_local_config_models(&connected, &[], &[], &mut out, &mut seen);
    for m in catalog_live_models() {
        if seen.insert((m.provider, m.id.clone())) {
            out.push(m);
        }
    }
    out
}

async fn fetch_claude_live_models(
    http: &reqwest::Client,
    oauth_token: Option<String>,
    api_key: Option<String>,
) -> Vec<LiveModelInfo> {
    let req = if let Some(tok) = oauth_token {
        http.get("https://api.anthropic.com/v1/models?limit=100")
            .bearer_auth(tok)
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", "oauth-2025-04-20")
    } else if let Some(key) = api_key {
        http.get("https://api.anthropic.com/v1/models?limit=100")
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01")
    } else {
        return Vec::new();
    };
    let Ok(resp) = req.send().await else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(val) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let Some(arr) = val.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in arr.iter().take(30) {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !id.starts_with("claude-") {
            continue;
        }
        let name = item
            .get("display_name")
            .and_then(Value::as_str)
            .unwrap_or(id);
        let ctx = item
            .get("max_input_tokens")
            .or_else(|| item.get("context_window"))
            .and_then(Value::as_u64)
            .unwrap_or_else(|| {
                if id.contains("-5") || id.contains("opus-4-6") || id.contains("opus-4-8") {
                    1_000_000
                } else {
                    200_000
                }
            });
        push_unique_model(
            &mut out,
            &mut seen,
            ProviderPlan::Claude,
            id,
            name,
            ctx,
            "api",
        );
    }
    out
}

async fn fetch_codex_live_models(
    http: &reqwest::Client,
    codex_creds: Option<(String, Option<String>)>,
    openai_key: Option<String>,
    client_version: String,
) -> Vec<LiveModelInfo> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some((tok, account_id)) = codex_creds {
        let mut req = http
            .get(format!(
                "https://chatgpt.com/backend-api/codex/models?client_version={client_version}"
            ))
            .bearer_auth(tok);
        if let Some(aid) = account_id {
            req = req.header("ChatGPT-Account-ID", aid);
        }
        if let Ok(resp) = req.send().await
            && resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
        {
            parse_codex_models_payload(&val, "api", &mut out, &mut seen);
        }
    }
    if out.is_empty()
        && let Some(key) = openai_key
        && let Ok(resp) = http
            .get("https://api.openai.com/v1/models")
            .bearer_auth(key)
            .send()
            .await
        && resp.status().is_success()
        && let Ok(val) = resp.json::<Value>().await
        && let Some(arr) = val.get("data").and_then(Value::as_array)
    {
        let mut candidates: Vec<(i64, String)> = Vec::new();
        for item in arr {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let keep = id.starts_with("gpt-6")
                || id.starts_with("gpt-5")
                || id.contains("codex")
                || id.starts_with("o3")
                || id.starts_with("o4");
            if !keep || !is_runnable_agent_model(id) {
                continue;
            }
            let created = item.get("created").and_then(Value::as_i64).unwrap_or(0);
            candidates.push((created, id.to_string()));
        }
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, id) in candidates.into_iter().take(20) {
            let ctx = if id.starts_with("gpt-6") || id.starts_with("gpt-5.6") {
                1_050_000
            } else {
                272_000
            };
            push_unique_model(
                &mut out,
                &mut seen,
                ProviderPlan::Codex,
                &id,
                &id,
                ctx,
                "api",
            );
        }
    }
    out
}

fn format_agy_model_display(id: &str) -> String {
    match id {
        "gemini-4-neon" => "Gemini Neon".to_string(),
        "gemini-4-carbon" => "Gemini Carbon".to_string(),
        "gemini-helium" => "Gemini Helium".to_string(),
        "gemini-4-hydrogen" => "Gemini Hydrogen".to_string(),
        "gemini-pro-orchestrator" => "Orchestrator".to_string(),
        other => other.to_string(),
    }
}

async fn fetch_agy_live_models() -> Vec<LiveModelInfo> {
    let Some(bin) = resolve_cli_binary_for_plan(ProviderPlan::Gemini) else {
        return Vec::new();
    };
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.arg("models")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(6), cmd.output()).await else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let stdout_str = String::from_utf8_lossy(&output.stdout);
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    if let Ok(val) = serde_json::from_str::<Value>(stdout_str.trim())
        && let Some(arr) = val
            .as_array()
            .or_else(|| val.get("models").and_then(Value::as_array))
            .or_else(|| val.get("data").and_then(Value::as_array))
    {
        for item in arr.iter().take(25) {
            let Some(id) = item
                .get("id")
                .or_else(|| item.get("slug"))
                .or_else(|| item.get("model"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let display = item
                .get("display_name")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map_or_else(|| format_agy_model_display(id), ToOwned::to_owned);
            let ctx = item
                .get("context_window")
                .and_then(Value::as_u64)
                .unwrap_or(512_000);
            push_unique_model(
                &mut out,
                &mut seen,
                ProviderPlan::Gemini,
                id,
                &display,
                ctx,
                "cli",
            );
        }
        return out;
    }

    let mut ordered_bases: Vec<String> = Vec::new();
    let mut efforts_by_base: BTreeMap<String, Vec<ReasoningEffort>> = BTreeMap::new();
    let mut bare_seen: BTreeSet<String> = BTreeSet::new();

    for line in stdout_str.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        for raw_tok in trimmed.split_whitespace() {
            let tok =
                raw_tok.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | '`'));
            if (tok.starts_with("gemini-") || tok.starts_with("claude-") || tok.starts_with("gpt-"))
                && tok.len() >= 8
                && tok.len() <= 64
                && tok
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
            {
                let (base_id, parsed_eff) = if let Some(b) = tok.strip_suffix("-low") {
                    (b, Some(ReasoningEffort::Low))
                } else if let Some(b) = tok.strip_suffix("-medium") {
                    (b, Some(ReasoningEffort::Medium))
                } else if let Some(b) = tok.strip_suffix("-high") {
                    (b, Some(ReasoningEffort::High))
                } else if let Some(b) = tok.strip_suffix("-xhigh") {
                    (b, Some(ReasoningEffort::Xhigh))
                } else if let Some(b) = tok.strip_suffix("-max") {
                    (b, Some(ReasoningEffort::Max))
                } else {
                    (tok, None)
                };
                if !efforts_by_base.contains_key(base_id) {
                    ordered_bases.push(base_id.to_string());
                    efforts_by_base.insert(base_id.to_string(), Vec::new());
                }
                if let Some(eff) = parsed_eff {
                    let list = efforts_by_base.entry(base_id.to_string()).or_default();
                    if !list.contains(&eff) {
                        list.push(eff);
                    }
                } else {
                    bare_seen.insert(base_id.to_string());
                }
            }
        }
    }

    for base_id in ordered_bases {
        let display = format_agy_model_display(&base_id);
        let mut effs = efforts_by_base.remove(&base_id).unwrap_or_default();
        if effs.is_empty() && bare_seen.contains(&base_id) {
            effs.push(ReasoningEffort::Off);
        } else {
            effs.sort_by_key(|e| e.sort_rank());
        }
        let default_eff = if effs.contains(&ReasoningEffort::Medium) {
            Some(ReasoningEffort::Medium)
        } else {
            effs.first().copied()
        };
        push_model_with_efforts(
            &mut out,
            &mut seen,
            ProviderPlan::Gemini,
            &base_id,
            &display,
            512_000,
            Some(effs),
            default_eff,
            "cli",
        );
    }
    out
}

async fn fetch_opencode_endpoint_models(
    http: &reqwest::Client,
    url: &str,
    plan: ProviderPlan,
    api_key: Option<String>,
    limit: usize,
) -> Vec<LiveModelInfo> {
    let mut req = http.get(url);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    let Ok(resp) = req.send().await else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(val) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let Some(arr) = val.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut ranked: Vec<(bool, String, &Value)> = Vec::new();
    for item in arr {
        if item
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t != "chat")
        {
            continue;
        }
        let tools_ok = item
            .pointer("/capabilities/tools/supported")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !tools_ok {
            continue;
        }
        let featured = item
            .pointer("/go/featured")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let rel = item
            .get("release_date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        ranked.push((featured, rel, item));
    }
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (_, _, item) in ranked.into_iter().take(limit) {
        let Some(raw_id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let id = if plan == ProviderPlan::OpenCodeGo && !raw_id.starts_with("opencode-go/") {
            format!("opencode-go/{raw_id}")
        } else {
            raw_id.to_string()
        };
        let name = item.get("name").and_then(Value::as_str).unwrap_or(raw_id);
        let ctx = item
            .pointer("/limit/context")
            .and_then(Value::as_u64)
            .unwrap_or(200_000);
        let efforts = item
            .pointer("/capabilities/reasoning/effort")
            .and_then(Value::as_array)
            .map(|a| parse_effort_values(a));
        push_model_with_efforts(
            &mut out, &mut seen, plan, &id, name, ctx, efforts, None, "api",
        );
    }
    out
}

async fn fetch_openrouter_live_models(
    http: &reqwest::Client,
    api_key: Option<String>,
) -> Vec<LiveModelInfo> {
    let resp = if let Some(key) = api_key {
        match http
            .get("https://openrouter.ai/api/v1/models/user")
            .bearer_auth(&key)
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => Some(r),
            _ => http
                .get("https://openrouter.ai/api/v1/models")
                .send()
                .await
                .ok()
                .filter(|r| r.status().is_success()),
        }
    } else {
        http.get("https://openrouter.ai/api/v1/models")
            .send()
            .await
            .ok()
            .filter(|r| r.status().is_success())
    };
    let Some(resp) = resp else {
        return Vec::new();
    };
    let Ok(val) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let Some(arr) = val.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut ranked: Vec<(u8, i64, &Value)> = Vec::new();
    let major_prefixes = [
        "anthropic/",
        "openai/",
        "google/",
        "deepseek/",
        "qwen/",
        "moonshotai/",
        "x-ai/",
        "meta-llama/",
    ];
    for item in arr {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_runnable_agent_model(id) {
            continue;
        }
        let has_tools = item
            .get("supported_parameters")
            .and_then(Value::as_array)
            .is_none_or(|p| p.iter().any(|x| x.as_str() == Some("tools")));
        if !has_tools {
            continue;
        }
        let tier = u8::from(major_prefixes.iter().any(|p| id.starts_with(p)));
        let created = item.get("created").and_then(Value::as_i64).unwrap_or(0);
        ranked.push((tier, created, item));
    }
    ranked.sort_by_key(|a| (std::cmp::Reverse(a.0), std::cmp::Reverse(a.1)));

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (_, _, item) in ranked.into_iter().take(80) {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let name = item.get("name").and_then(Value::as_str).unwrap_or(id);
        let ctx = item
            .get("context_length")
            .and_then(Value::as_u64)
            .unwrap_or(128_000);
        let efforts = item
            .pointer("/reasoning/supported_efforts")
            .and_then(Value::as_array)
            .map(|a| parse_effort_values(a));
        let default_eff = item
            .pointer("/reasoning/default_effort")
            .and_then(Value::as_str)
            .and_then(parse_effort_token);
        push_model_with_efforts(
            &mut out,
            &mut seen,
            ProviderPlan::OpenRouter,
            id,
            name,
            ctx,
            efforts,
            default_eff,
            "api",
        );
    }
    out
}

async fn fetch_models_dev_registry(
    http: &reqwest::Client,
) -> BTreeMap<ProviderPlan, Vec<LiveModelInfo>> {
    let mut map: BTreeMap<ProviderPlan, Vec<LiveModelInfo>> = BTreeMap::new();
    let Ok(resp) = http.get("https://models.dev/api.json").send().await else {
        return map;
    };
    if !resp.status().is_success() {
        return map;
    }
    let Ok(val) = resp.json::<Value>().await else {
        return map;
    };

    let mapping: &[(&str, ProviderPlan, usize)] = &[
        ("anthropic", ProviderPlan::Claude, 14),
        ("openai", ProviderPlan::Codex, 16),
        ("google", ProviderPlan::Gemini, 14),
        ("opencode", ProviderPlan::OpenCode, 30),
        ("opencode-go", ProviderPlan::OpenCodeGo, 25),
        ("openrouter", ProviderPlan::OpenRouter, 40),
    ];

    for (key, plan, max_items) in mapping {
        let Some(models_obj) = val
            .get(*key)
            .and_then(|p| p.get("models"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let mut ranked: Vec<(String, String, &Value)> = Vec::new();
        for (mid, m) in models_obj {
            if m.get("status").and_then(Value::as_str) == Some("deprecated") {
                continue;
            }
            if !is_runnable_agent_model(mid) {
                continue;
            }
            if !m.get("tool_call").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let text_out = m
                .pointer("/modalities/output")
                .and_then(Value::as_array)
                .is_none_or(|arr| arr.iter().any(|v| v.as_str() == Some("text")));
            if !text_out {
                continue;
            }
            let rel = m
                .get("release_date")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            ranked.push((rel, mid.clone(), m));
        }
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        let mut list = Vec::new();
        let mut seen = BTreeSet::new();
        for (_, raw_id, m) in ranked.into_iter().take(*max_items) {
            let id = if *plan == ProviderPlan::OpenCodeGo && !raw_id.starts_with("opencode-go/") {
                format!("opencode-go/{raw_id}")
            } else {
                raw_id.clone()
            };
            let name = m.get("name").and_then(Value::as_str).unwrap_or(&raw_id);
            let ctx = m
                .pointer("/limit/context")
                .and_then(Value::as_u64)
                .unwrap_or(200_000);
            push_unique_model(&mut list, &mut seen, *plan, &id, name, ctx, "models.dev");
        }
        if !list.is_empty() {
            map.insert(*plan, list);
        }
    }
    map
}

pub async fn discover_live_models_with_remote(
    store: &CaptainStore,
    workspace_id: &WorkspaceId,
) -> Vec<LiveModelInfo> {
    let rows = store
        .list_account_secrets_internal(workspace_id)
        .unwrap_or_default();

    let mut connected: BTreeSet<ProviderPlan> = BTreeSet::new();
    let mut claude_oauth: Option<String> = None;
    let mut codex_creds: Option<(String, Option<String>)> = None;
    let mut codex_dirs: Vec<PathBuf> = Vec::new();
    let mut grok_dirs: Vec<PathBuf> = Vec::new();
    let mut grok_has_default_home = false;
    let mut opencode_key: Option<String> = None;
    let mut opencode_go_key: Option<String> = None;
    let mut openrouter_key: Option<String> = None;

    for (acc, secret) in &rows {
        if !acc.enabled {
            continue;
        }
        connected.insert(acc.provider);
        match acc.provider {
            ProviderPlan::Claude => {
                if claude_oauth.is_none() {
                    claude_oauth = read_claude_oauth_token(acc, secret);
                }
            }
            ProviderPlan::Codex => {
                if !acc.config_dir.trim().is_empty() {
                    codex_dirs.push(expand_home(&acc.config_dir));
                }
                if codex_creds.is_none() && !acc.config_dir.trim().is_empty() {
                    codex_creds = read_codex_oauth_creds(&acc.config_dir);
                }
            }
            ProviderPlan::Gemini => {}
            ProviderPlan::Grok => {
                if !acc.config_dir.trim().is_empty() {
                    let p = expand_home(&acc.config_dir);
                    if !grok_dirs.contains(&p) {
                        grok_dirs.push(p);
                    }
                } else {
                    grok_has_default_home = true;
                }
            }
            ProviderPlan::OpenCode => {
                if opencode_key.is_none() && !secret.trim().is_empty() {
                    opencode_key = Some(secret.trim().to_string());
                }
            }
            ProviderPlan::OpenCodeGo => {
                if opencode_go_key.is_none() && !secret.trim().is_empty() {
                    opencode_go_key = Some(secret.trim().to_string());
                }
            }
            ProviderPlan::OpenRouter => {
                if openrouter_key.is_none() {
                    openrouter_key = resolve_openrouter_key(acc, secret);
                }
            }
        }
    }
    if grok_has_default_home {
        let def_grok = expand_home("~/.grok");
        if !grok_dirs.contains(&def_grok) {
            grok_dirs.push(def_grok);
        }
    }

    if connected.is_empty() {
        return Vec::new();
    }

    let anthropic_key: Option<String> = None;
    let openai_key: Option<String> = None;

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let local_dirs = codex_dirs;
    let local_grok_dirs = grok_dirs.clone();
    let connected_for_blocking = connected.clone();
    let (local_models, codex_client_ver) = tokio::task::spawn_blocking(move || {
        let mut local_out = Vec::new();
        let mut local_seen = BTreeSet::new();
        discover_local_config_models(
            &connected_for_blocking,
            &local_dirs,
            &local_grok_dirs,
            &mut local_out,
            &mut local_seen,
        );
        let ver = if connected_for_blocking.contains(&ProviderPlan::Codex) {
            detect_codex_client_version()
        } else {
            "0.162.1".to_string()
        };
        (local_out, ver)
    })
    .await
    .unwrap_or_else(|_| (Vec::new(), "0.162.1".to_string()));

    for m in local_models {
        if connected.contains(&m.provider) && seen.insert((m.provider, m.id.clone())) {
            out.push(m);
        }
    }

    let has_local_grok_models = out.iter().any(|m| m.provider == ProviderPlan::Grok);
    let grok_fallback_home = if grok_has_default_home {
        None
    } else {
        grok_dirs.first().cloned()
    };

    let offline_mode = std::env::var("HELMROOM_OFFLINE")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| std::env::var("CAPTAIN_OFFLINE").ok())
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    if offline_mode {
        if connected.contains(&ProviderPlan::Gemini) {
            for m in fetch_agy_live_models().await {
                if seen.insert((m.provider, m.id.clone())) {
                    out.push(m);
                }
            }
        }
        if connected.contains(&ProviderPlan::Grok) && !has_local_grok_models {
            for m in fetch_grok_cli_models(grok_fallback_home.as_deref()).await {
                if seen.insert((m.provider, m.id.clone())) {
                    out.push(m);
                }
            }
        }
    } else if let Ok(http) = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(12))
        .user_agent("helmroom-daemon/0.1")
        .build()
    {
        let fetch_claude = async {
            if connected.contains(&ProviderPlan::Claude) {
                fetch_claude_live_models(&http, claude_oauth, anthropic_key).await
            } else {
                Vec::new()
            }
        };
        let fetch_codex = async {
            if connected.contains(&ProviderPlan::Codex) {
                fetch_codex_live_models(&http, codex_creds, openai_key, codex_client_ver).await
            } else {
                Vec::new()
            }
        };
        let fetch_gemini = async {
            if connected.contains(&ProviderPlan::Gemini) {
                fetch_agy_live_models().await
            } else {
                Vec::new()
            }
        };
        let fetch_grok = async {
            if connected.contains(&ProviderPlan::Grok) && !has_local_grok_models {
                fetch_grok_cli_models(grok_fallback_home.as_deref()).await
            } else {
                Vec::new()
            }
        };
        let fetch_oc = async {
            if connected.contains(&ProviderPlan::OpenCode) {
                fetch_opencode_endpoint_models(
                    &http,
                    "https://opencode.ai/inference/v1/models",
                    ProviderPlan::OpenCode,
                    opencode_key,
                    35,
                )
                .await
            } else {
                Vec::new()
            }
        };
        let fetch_oc_go = async {
            if connected.contains(&ProviderPlan::OpenCodeGo) {
                fetch_opencode_endpoint_models(
                    &http,
                    "https://opencode.ai/inference/go/v1/models",
                    ProviderPlan::OpenCodeGo,
                    opencode_go_key,
                    30,
                )
                .await
            } else {
                Vec::new()
            }
        };
        let fetch_or = async {
            if connected.contains(&ProviderPlan::OpenRouter) {
                fetch_openrouter_live_models(&http, openrouter_key).await
            } else {
                Vec::new()
            }
        };

        let (claude_live, codex_live, gemini_live, grok_live, oc_live, oc_go_live, or_live) = tokio::join!(
            fetch_claude,
            fetch_codex,
            fetch_gemini,
            fetch_grok,
            fetch_oc,
            fetch_oc_go,
            fetch_or,
        );

        let direct_batches: [(ProviderPlan, Vec<LiveModelInfo>); 7] = [
            (ProviderPlan::Claude, claude_live),
            (ProviderPlan::Codex, codex_live),
            (ProviderPlan::Gemini, gemini_live),
            (ProviderPlan::Grok, grok_live),
            (ProviderPlan::OpenCode, oc_live),
            (ProviderPlan::OpenCodeGo, oc_go_live),
            (ProviderPlan::OpenRouter, or_live),
        ];

        let mut missing_direct: BTreeSet<ProviderPlan> = BTreeSet::new();
        for (plan, direct) in direct_batches {
            if !connected.contains(&plan) {
                continue;
            }
            if direct.is_empty() {
                if !(plan == ProviderPlan::Grok && has_local_grok_models) {
                    missing_direct.insert(plan);
                }
            } else {
                for m in direct {
                    if seen.insert((m.provider, m.id.clone())) {
                        out.push(m);
                    }
                }
            }
        }

        if !missing_direct.is_empty() {
            if missing_direct.contains(&ProviderPlan::Gemini) {
                for m in catalog_live_models()
                    .into_iter()
                    .filter(|m| m.provider == ProviderPlan::Gemini)
                {
                    if seen.insert((m.provider, m.id.clone())) {
                        out.push(m);
                    }
                }
            }
            let registry = fetch_models_dev_registry(&http).await;
            for plan in missing_direct {
                if let Some(reg_models) = registry.get(&plan) {
                    for m in reg_models {
                        if seen.insert((m.provider, m.id.clone())) {
                            out.push(m.clone());
                        }
                    }
                }
            }
        }
    }

    for plan in &connected {
        let count_for_plan = out.iter().filter(|m| m.provider == *plan).count();
        if count_for_plan == 0 {
            for m in catalog_live_models()
                .into_iter()
                .filter(|m| m.provider == *plan)
            {
                if seen.insert((m.provider, m.id.clone())) {
                    out.push(m);
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct ResolvedAccountExecution {
    pub binary: Option<PathBuf>,
    pub envs: Vec<(String, String)>,
    pub account_id: Option<helmroom_core::types::AccountId>,
    pub cli_command: String,
}

pub fn resolve_account_execution(
    store: &CaptainStore,
    workspace_id: &WorkspaceId,
    provider: ProviderPlan,
    preferred_account_id: Option<&helmroom_core::types::AccountId>,
) -> ResolvedAccountExecution {
    let default_bin = resolve_cli_binary_for_plan(provider);
    let Ok(rows) = store.list_account_secrets_internal(workspace_id) else {
        return ResolvedAccountExecution {
            binary: default_bin,
            envs: Vec::new(),
            account_id: None,
            cli_command: String::new(),
        };
    };
    let matching: Vec<(ProviderAccount, String)> = rows
        .into_iter()
        .filter(|(a, _)| a.provider == provider && a.enabled)
        .collect();
    if matching.is_empty() {
        return ResolvedAccountExecution {
            binary: default_bin,
            envs: Vec::new(),
            account_id: None,
            cli_command: String::new(),
        };
    }
    let Some(chosen) = (if let Some(pid) = preferred_account_id {
        matching
            .iter()
            .find(|(a, _)| &a.id == pid)
            .or_else(|| matching.first())
    } else {
        matching.iter().max_by_key(|(a, _)| {
            (
                a.weekly_left_pct.unwrap_or(100),
                a.five_hour_left_pct.unwrap_or(100),
                u8::from(a.is_default),
            )
        })
    }) else {
        return ResolvedAccountExecution {
            binary: default_bin,
            envs: Vec::new(),
            account_id: None,
            cli_command: String::new(),
        };
    };

    let (acc, secret) = chosen;
    let custom_cli = acc.cli_command.trim();
    let custom_dir = acc.config_dir.trim();
    let binary = if !custom_cli.is_empty() {
        resolve_cli_command(custom_cli).or(default_bin)
    } else {
        default_bin
    };

    let mut envs = Vec::new();
    match provider {
        ProviderPlan::Claude => {
            if !custom_dir.is_empty() {
                // why: honor explicit per-account CLAUDE_CONFIG_DIR so MCP servers, hooks, plugins, and settings are preserved
                let expanded = expand_home(custom_dir);
                envs.push((
                    "CLAUDE_CONFIG_DIR".to_string(),
                    expanded.display().to_string(),
                ));
            } else if custom_cli.is_empty() {
                // why: isolate token-only accounts that have no wrapper or explicit config_dir; when a custom CLI wrapper like claude-acc1 is configured, leave CLAUDE_CONFIG_DIR unset so the wrapper selects its own profile directory
                if let Ok(isolated_dir) =
                    store.prepare_managed_profile_dir(ProviderPlan::Claude, acc.id.as_str())
                {
                    envs.push((
                        "CLAUDE_CONFIG_DIR".to_string(),
                        isolated_dir.display().to_string(),
                    ));
                }
            }
            if !secret.trim().is_empty() {
                envs.push((
                    "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
                    secret.trim().to_string(),
                ));
            }
        }
        ProviderPlan::Codex => {
            if !custom_dir.is_empty() {
                let expanded = expand_home(custom_dir);
                envs.push(("CODEX_HOME".to_string(), expanded.display().to_string()));
            }
        }
        ProviderPlan::Gemini => {}
        ProviderPlan::Grok => {
            if !custom_dir.is_empty() {
                let expanded = expand_home(custom_dir);
                envs.push(("GROK_HOME".to_string(), expanded.display().to_string()));
            }
        }
        ProviderPlan::OpenCode => {
            if !custom_dir.is_empty() {
                let expanded = expand_home(custom_dir);
                envs.push((
                    "OPENCODE_CONFIG_DIR".to_string(),
                    expanded.display().to_string(),
                ));
            } else if custom_cli.is_empty()
                && let Ok(isolated_dir) =
                    store.prepare_managed_profile_dir(ProviderPlan::OpenCode, acc.id.as_str())
            {
                envs.push((
                    "OPENCODE_CONFIG_DIR".to_string(),
                    isolated_dir.display().to_string(),
                ));
                envs.push((
                    "XDG_DATA_HOME".to_string(),
                    isolated_dir.join("share").display().to_string(),
                ));
            }
            if !secret.trim().is_empty() {
                envs.push(("OPENCODE_API_KEY".to_string(), secret.trim().to_string()));
            }
        }
        ProviderPlan::OpenCodeGo => {
            if !custom_dir.is_empty() {
                let expanded = expand_home(custom_dir);
                envs.push((
                    "OPENCODE_CONFIG_DIR".to_string(),
                    expanded.display().to_string(),
                ));
            } else if custom_cli.is_empty()
                && let Ok(isolated_dir) =
                    store.prepare_managed_profile_dir(ProviderPlan::OpenCodeGo, acc.id.as_str())
            {
                envs.push((
                    "OPENCODE_CONFIG_DIR".to_string(),
                    isolated_dir.display().to_string(),
                ));
                envs.push((
                    "XDG_DATA_HOME".to_string(),
                    isolated_dir.join("share").display().to_string(),
                ));
            }
            if !secret.trim().is_empty() {
                envs.push(("OPENCODE_API_KEY".to_string(), secret.trim().to_string()));
            }
            if !acc.workspace_ref.trim().is_empty() {
                envs.push((
                    "OPENCODE_WORKSPACE_ID".to_string(),
                    acc.workspace_ref.trim().to_string(),
                ));
            }
        }
        ProviderPlan::OpenRouter => {
            if !custom_dir.is_empty() {
                let expanded = expand_home(custom_dir);
                envs.push((
                    "PI_CODING_AGENT_DIR".to_string(),
                    expanded.display().to_string(),
                ));
            } else if custom_cli.is_empty()
                && let Ok(isolated_dir) =
                    store.prepare_managed_profile_dir(ProviderPlan::OpenRouter, acc.id.as_str())
            {
                envs.push((
                    "PI_CODING_AGENT_DIR".to_string(),
                    isolated_dir.display().to_string(),
                ));
            }
            if let Some(key) = resolve_openrouter_key(acc, secret) {
                envs.push(("OPENROUTER_API_KEY".to_string(), key));
            }
        }
    }
    ResolvedAccountExecution {
        binary,
        envs,
        account_id: Some(acc.id.clone()),
        cli_command: if custom_cli.is_empty() {
            provider.binary_name().to_string()
        } else {
            custom_cli.to_string()
        },
    }
}

pub fn resolve_account_envs_for_execution(
    store: &CaptainStore,
    workspace_id: &WorkspaceId,
    provider: ProviderPlan,
    preferred_account_id: Option<&helmroom_core::types::AccountId>,
) -> Vec<(String, String)> {
    resolve_account_execution(store, workspace_id, provider, preferred_account_id).envs
}
