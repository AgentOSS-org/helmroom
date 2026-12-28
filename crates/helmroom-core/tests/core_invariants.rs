use std::collections::BTreeSet;

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::clock::{Clock, FixedClock};
use helmroom_core::contract::{PROTOCOL_VERSION, validate_protocol_header};
use helmroom_core::error::ErrorCode;
use helmroom_core::provider::{
    ProviderPlan, ReasoningEffort, StreamEvent, build_resume_command,
    build_resume_command_with_profile, build_start_command, build_start_command_with_profile,
    parse_stream_frame, parse_stream_line,
};
use helmroom_core::security::{
    MAX_MESSAGE_BODY_BYTES, redact_secrets, sanitize_user_text, solve_pow, validate_cli_url,
    validate_shared_rel_path, validate_worktree_rel_path, verify_pow,
};
use helmroom_core::state::{
    ChatNodeRef, MAX_MESSAGE_HOPS, WorkerState, WorkerTransition, apply_worker_transition,
    detect_file_overlaps, validate_mission_message, validate_node_chat_route,
};
use helmroom_core::types::{ChatRelation, MissionId, MissionStatus, WorkerId, WorkspaceId};

#[test]
fn seven_locked_provider_plans_map_to_expected_native_harnesses() {
    assert_eq!(ProviderPlan::ALL.len(), 7);
    assert_eq!(ProviderPlan::Claude.binary_name(), "claude");
    assert_eq!(ProviderPlan::Codex.binary_name(), "codex");
    assert_eq!(ProviderPlan::Gemini.binary_name(), "agy");
    assert_eq!(ProviderPlan::Grok.binary_name(), "grok");
    assert_eq!(ProviderPlan::OpenCode.binary_name(), "opencode");
    assert_eq!(ProviderPlan::OpenCodeGo.binary_name(), "opencode");
    assert_eq!(ProviderPlan::OpenRouter.binary_name(), "pi");

    for plan in ProviderPlan::ALL {
        assert_eq!(ProviderPlan::parse(plan.id()).unwrap(), plan);
        let start = build_start_command(plan, "run tests");
        assert_eq!(start.program, plan.binary_name());
        assert!(start.args.iter().any(|a| a == "run tests"));
        let resume = build_resume_command(plan, "sess-42", "keep going");
        assert_eq!(resume.program, plan.binary_name());
        assert!(resume.args.iter().any(|a| a == "sess-42"));
        assert!(resume.args.iter().any(|a| a == "keep going"));
    }
    let codex_start = build_start_command(ProviderPlan::Codex, "hello");
    assert!(
        codex_start
            .args
            .iter()
            .any(|a| a == "--skip-git-repo-check")
    );
    let codex_resume = build_resume_command(ProviderPlan::Codex, "sess-1", "hello");
    assert!(
        codex_resume
            .args
            .iter()
            .any(|a| a == "--skip-git-repo-check")
    );
    let claude_prof = build_start_command_with_profile(
        ProviderPlan::Claude,
        "claude-sonnet-5-5",
        ReasoningEffort::Medium,
        "hello",
    );
    assert_eq!(
        claude_prof.args,
        vec![
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--dangerously-skip-permissions",
            "--model",
            "claude-sonnet-5-5",
            "--effort",
            "medium",
            "--",
            "hello",
        ]
    );
    assert!(
        codex_start
            .args
            .iter()
            .any(|a| a == "--dangerously-bypass-approvals-and-sandbox")
    );
    assert!(
        codex_resume
            .args
            .iter()
            .any(|a| a == "--dangerously-bypass-approvals-and-sandbox")
    );
    let gemini_prof = build_start_command_with_profile(
        ProviderPlan::Gemini,
        "gemini-4-neon",
        ReasoningEffort::Xhigh,
        "hello",
    );
    assert_eq!(
        gemini_prof.args,
        vec![
            "--output-format",
            "stream-json",
            "--dangerously-skip-permissions",
            "--disable-slash-commands",
            "--model",
            "gemini-4-neon",
            "--effort",
            "xhigh",
            "-p",
            "hello",
        ]
    );
    assert_eq!(
        helmroom_core::supported_efforts_for(ProviderPlan::Gemini, "gemini-4-neon"),
        vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ]
    );
    assert_eq!(
        helmroom_core::supported_efforts_for(ProviderPlan::Codex, "gpt-5.4"),
        vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ]
    );
    let codex_xhigh = build_start_command_with_profile(
        ProviderPlan::Codex,
        "gpt-5.4",
        ReasoningEffort::Xhigh,
        "hello",
    );
    assert!(
        codex_xhigh
            .args
            .windows(2)
            .any(|w| w == ["-c", "model_reasoning_effort=xhigh"])
    );
    let opencode_prof = build_start_command_with_profile(
        ProviderPlan::OpenCode,
        "openai/gpt-5.4",
        ReasoningEffort::Xhigh,
        "hello",
    );
    assert_eq!(
        opencode_prof.args,
        vec![
            "run",
            "--format",
            "json",
            "--model",
            "openai/gpt-5.4#xhigh",
            "--",
            "hello",
        ]
    );
    let pi_minimal = build_start_command_with_profile(
        ProviderPlan::OpenRouter,
        "anthropic/claude-sonnet-4-6",
        ReasoningEffort::Minimal,
        "hello",
    );
    assert!(
        pi_minimal
            .args
            .windows(2)
            .any(|w| w == ["--thinking", "minimal"])
    );
    let carbon_prof = build_start_command_with_profile(
        ProviderPlan::Gemini,
        "gemini-4-carbon",
        ReasoningEffort::Xhigh,
        "hello",
    );
    assert!(
        carbon_prof
            .args
            .windows(2)
            .any(|w| w == ["--effort", "high"])
    );
    let orch_prof = build_start_command_with_profile(
        ProviderPlan::Gemini,
        "gemini-pro-orchestrator",
        ReasoningEffort::High,
        "hello",
    );
    assert!(!orch_prof.args.iter().any(|a| a == "--effort"));
}

#[test]
fn only_human_operator_can_merge_ready_worker() {
    let ws = WorkspaceId::default_workspace();
    let m1 = MissionId::parse("m-1").unwrap();
    let w1 = WorkerId::parse("w-1").unwrap();
    let human = Principal::operator(ws.clone(), "dub");
    let captain = Principal::captain(ws.clone(), "tok-cap", m1.clone());
    let worker = Principal::worker(ws.clone(), "tok-wrk", m1, w1);
    let external = Principal::external_agent(
        ws,
        "tok-ext",
        "cursor",
        BTreeSet::from([Scope::WorkerMerge, Scope::MissionRead]),
    );

    assert_eq!(
        apply_worker_transition(
            WorkerState::ReadyForReview,
            WorkerTransition::Merge,
            &captain
        )
        .unwrap_err()
        .code,
        ErrorCode::Forbidden,
        "captain token must never merge branches"
    );
    assert_eq!(
        apply_worker_transition(
            WorkerState::ReadyForReview,
            WorkerTransition::Merge,
            &worker
        )
        .unwrap_err()
        .code,
        ErrorCode::Forbidden,
        "worker token must never merge branches"
    );
    assert_eq!(
        apply_worker_transition(
            WorkerState::ReadyForReview,
            WorkerTransition::Merge,
            &external
        )
        .unwrap_err()
        .code,
        ErrorCode::Forbidden,
        "external agent token must strip WorkerMerge even if requested"
    );
    assert_eq!(
        apply_worker_transition(WorkerState::Running, WorkerTransition::Merge, &human)
            .unwrap_err()
            .code,
        ErrorCode::InvalidTransition,
        "human cannot merge before ReadyForReview"
    );
    assert_eq!(
        apply_worker_transition(WorkerState::ReadyForReview, WorkerTransition::Merge, &human)
            .unwrap(),
        WorkerState::Merged
    );
}

#[test]
fn worker_can_spawn_only_direct_children_under_itself() {
    let ws = WorkspaceId::default_workspace();
    let m1 = MissionId::parse("m-1").unwrap();
    let m2 = MissionId::parse("m-2").unwrap();
    let w1 = WorkerId::parse("w-1").unwrap();
    let w2 = WorkerId::parse("w-2").unwrap();
    let worker = Principal::worker(ws, "tok-w", m1.clone(), w1.clone());
    assert_eq!(worker.actor_type, ActorType::Worker);
    assert!(worker.require_spawn_parent(&m1, Some(&w1)).is_ok());
    assert_eq!(
        worker.require_spawn_parent(&m1, None).unwrap_err().code,
        ErrorCode::Forbidden,
        "worker cannot spoof Captain as parent"
    );
    assert_eq!(
        worker
            .require_spawn_parent(&m1, Some(&w2))
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "worker cannot spawn under a sibling or unrelated worker"
    );
    assert_eq!(
        worker
            .require_spawn_parent(&m2, Some(&w1))
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "worker cannot spawn in another mission"
    );
    assert!(worker.require_scope(Scope::InboxAsk).is_ok());
    assert!(worker.require_scope(Scope::ChatSend).is_ok());
    assert!(worker.require_scope(Scope::WorkspaceWrite).is_ok());
    assert!(worker.require_scope(Scope::WorkerStop).is_ok());
}

#[test]
fn waterfall_spawn_and_reassign_allow_descendants_and_block_siblings_or_parents() {
    let ws = WorkspaceId::default_workspace();
    let m1 = MissionId::parse("m-1").unwrap();
    let w_lead = WorkerId::parse("w-lead").unwrap();
    let w_sub = WorkerId::parse("w-sub").unwrap();
    let w_sibling = WorkerId::parse("w-sib").unwrap();
    let w_leaf = WorkerId::parse("w-leaf").unwrap();

    let cap = Principal::captain(ws.clone(), "tok-cap", m1.clone());
    assert!(
        cap.require_waterfall_spawn_parent(&m1, Some(&w_lead), &[])
            .is_ok(),
        "Captain can spawn directly under any crewmate in its mission"
    );
    assert!(
        cap.require_waterfall_spawn_parent(&m1, Some(&w_sub), std::slice::from_ref(&w_lead))
            .is_ok(),
        "Captain can spawn under nested depth-2+ crewmates"
    );
    assert!(
        cap.require_waterfall_reassign(
            &m1,
            &w_leaf,
            &[w_sub.clone(), w_lead.clone()],
            Some(&w_sibling),
            &[]
        )
        .is_ok(),
        "Captain can reassign crewmates anywhere inside its mission"
    );

    let lead = Principal::worker(ws, "tok-lead", m1.clone(), w_lead.clone());
    assert!(
        lead.require_waterfall_spawn_parent(&m1, Some(&w_sub), std::slice::from_ref(&w_lead))
            .is_ok(),
        "Lead crewmate can waterfall-spawn under its own descendant w_sub"
    );
    assert_eq!(
        lead.require_waterfall_spawn_parent(&m1, Some(&w_sibling), &[])
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "Lead crewmate cannot spawn under a sibling branch"
    );
    assert!(
        lead.require_waterfall_reassign(
            &m1,
            &w_leaf,
            &[w_sub.clone(), w_lead.clone()],
            Some(&w_lead),
            &[]
        )
        .is_ok(),
        "Lead crewmate can reassign its own descendant within its own subtree"
    );
    assert_eq!(
        lead.require_waterfall_reassign(&m1, &w_lead, &[], Some(&w_sibling), &[])
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "Crewmate cannot reassign itself"
    );
    assert_eq!(
        lead.require_waterfall_reassign(
            &m1,
            &w_leaf,
            &[w_sub.clone(), w_lead.clone()],
            Some(&w_sibling),
            &[]
        )
        .unwrap_err()
        .code,
        ErrorCode::Forbidden,
        "Lead crewmate cannot reassign its descendant outside its own subtree"
    );
    assert_eq!(
        lead.require_waterfall_reassign(&m1, &w_leaf, &[w_sub, w_lead], None, &[])
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "Lead crewmate cannot promote its descendant up to Captain"
    );
}

#[test]
fn waterfall_descendant_control_allows_ancestors_and_blocks_peers_parents_and_other_missions() {
    let ws = WorkspaceId::default_workspace();
    let m1 = MissionId::parse("m-1").unwrap();
    let m2 = MissionId::parse("m-2").unwrap();
    let w1 = WorkerId::parse("w-1").unwrap();
    let w2 = WorkerId::parse("w-2").unwrap();
    let w1a = WorkerId::parse("w-1a").unwrap();
    let w1b = WorkerId::parse("w-1b").unwrap();
    let w2a = WorkerId::parse("w-2a").unwrap();
    let w13 = WorkerId::parse("w-13").unwrap();
    let w_other_m = WorkerId::parse("w-other").unwrap();

    let human = Principal::operator(ws.clone(), "dub");
    let cap1 = Principal::captain(ws.clone(), "tok-cap1", m1.clone());
    let cap2 = Principal::captain(ws.clone(), "tok-cap2", m2.clone());
    let p_w1 = Principal::worker(ws.clone(), "tok-w1", m1.clone(), w1.clone());
    let p_w1a = Principal::worker(ws.clone(), "tok-w1a", m1.clone(), w1a.clone());
    let p_w2 = Principal::worker(ws.clone(), "tok-w2", m1.clone(), w2.clone());
    let ext_ro = Principal::external_agent(
        ws.clone(),
        "tok-ext-ro",
        "viewer",
        BTreeSet::from([Scope::MissionRead]),
    );
    let ext_stop = Principal::external_agent(
        ws,
        "tok-ext-stop",
        "controller",
        BTreeSet::from([Scope::WorkerStop]),
    );

    let anc_w1: Vec<WorkerId> = vec![];
    let anc_w1a = vec![w1.clone()];
    let anc_w1b = vec![w1.clone()];
    let anc_w2a = vec![w2.clone()];
    let anc_w13 = vec![w1a.clone(), w1.clone()];

    assert!(
        human
            .require_descendant_control(&m1, &w13, &anc_w13)
            .is_ok()
    );
    assert!(cap1.require_descendant_control(&m1, &w1, &anc_w1).is_ok());
    assert!(cap1.require_descendant_control(&m1, &w1a, &anc_w1a).is_ok());
    assert!(cap1.require_descendant_control(&m1, &w13, &anc_w13).is_ok());
    assert_eq!(
        cap1.require_descendant_control(&m2, &w_other_m, &[])
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "captain cannot stop crewmates in another captain's mission"
    );
    assert_eq!(
        cap2.require_descendant_control(&m1, &w1, &anc_w1)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );

    assert!(p_w1.require_descendant_control(&m1, &w1a, &anc_w1a).is_ok());
    assert!(p_w1.require_descendant_control(&m1, &w13, &anc_w13).is_ok());
    assert_eq!(
        p_w1.require_descendant_control(&m1, &w1, &anc_w1)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "crewmate cannot self-kill"
    );
    assert_eq!(
        p_w1.require_descendant_control(&m1, &w2, &[])
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "crewmate cannot kill sibling"
    );
    assert_eq!(
        p_w1.require_descendant_control(&m1, &w2a, &anc_w2a)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "crewmate cannot kill cousin in another subtree"
    );
    assert_eq!(
        p_w1.require_descendant_control(&m2, &w_other_m, &[])
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );

    assert!(
        p_w1a
            .require_descendant_control(&m1, &w13, &anc_w13)
            .is_ok()
    );
    assert_eq!(
        p_w1a
            .require_descendant_control(&m1, &w1, &anc_w1)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "child crewmate cannot kill its parent"
    );
    assert_eq!(
        p_w1a
            .require_descendant_control(&m1, &w1b, &anc_w1b)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "depth-2 crewmate cannot kill sibling"
    );
    assert_eq!(
        p_w2.require_descendant_control(&m1, &w13, &anc_w13)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "uncle branch cannot kill another branch's deep descendant"
    );

    assert!(
        ext_stop
            .require_descendant_control(&m1, &w1a, &anc_w1a)
            .is_ok()
    );
    assert_eq!(
        ext_ro
            .require_descendant_control(&m1, &w1a, &anc_w1a)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
}

#[test]
fn scoped_chat_allows_parent_child_siblings_and_blocks_deep_descendants() {
    let m1 = MissionId::parse("m-1").unwrap();
    let m2 = MissionId::parse("m-2").unwrap();
    let w1 = WorkerId::parse("w-1").unwrap();
    let w2 = WorkerId::parse("w-2").unwrap();
    let w1a = WorkerId::parse("w-1a").unwrap();
    let w1b = WorkerId::parse("w-1b").unwrap();
    let w2a = WorkerId::parse("w-2a").unwrap();
    let w12 = WorkerId::parse("w-12").unwrap();
    let w13 = WorkerId::parse("w-13").unwrap();

    let cap1 = ChatNodeRef {
        mission_id: m1.clone(),
        worker_id: None,
        parent_worker_id: None,
        depth: 0,
    };
    let cap2 = ChatNodeRef {
        mission_id: m2,
        worker_id: None,
        parent_worker_id: None,
        depth: 0,
    };
    let d1_a = ChatNodeRef {
        mission_id: m1.clone(),
        worker_id: Some(w1.clone()),
        parent_worker_id: None,
        depth: 1,
    };
    let d1_b = ChatNodeRef {
        mission_id: m1.clone(),
        worker_id: Some(w2.clone()),
        parent_worker_id: None,
        depth: 1,
    };
    let d2_a = ChatNodeRef {
        mission_id: m1.clone(),
        worker_id: Some(w1a),
        parent_worker_id: Some(w1.clone()),
        depth: 2,
    };
    let d2_b = ChatNodeRef {
        mission_id: m1.clone(),
        worker_id: Some(w1b),
        parent_worker_id: Some(w1),
        depth: 2,
    };
    let d2_cousin = ChatNodeRef {
        mission_id: m1.clone(),
        worker_id: Some(w2a),
        parent_worker_id: Some(w2),
        depth: 2,
    };
    let d12 = ChatNodeRef {
        mission_id: m1.clone(),
        worker_id: Some(w12.clone()),
        parent_worker_id: Some(WorkerId::parse("w-11").unwrap()),
        depth: 12,
    };
    let d13 = ChatNodeRef {
        mission_id: m1,
        worker_id: Some(w13),
        parent_worker_id: Some(w12),
        depth: 13,
    };

    assert_eq!(
        validate_node_chat_route(&cap1, &cap2).unwrap(),
        ChatRelation::PeerCaptain
    );
    assert_eq!(
        validate_node_chat_route(&cap1, &d1_a).unwrap(),
        ChatRelation::ParentChild
    );
    assert_eq!(
        validate_node_chat_route(&d1_a, &cap1).unwrap(),
        ChatRelation::ParentChild
    );
    assert_eq!(
        validate_node_chat_route(&d1_a, &d1_b).unwrap(),
        ChatRelation::Sibling
    );
    assert_eq!(
        validate_node_chat_route(&d1_a, &d2_a).unwrap(),
        ChatRelation::ParentChild
    );
    assert_eq!(
        validate_node_chat_route(&d2_a, &d1_a).unwrap(),
        ChatRelation::ParentChild
    );
    assert_eq!(
        validate_node_chat_route(&d2_a, &d2_b).unwrap(),
        ChatRelation::Sibling
    );
    assert_eq!(
        validate_node_chat_route(&d13, &d12).unwrap(),
        ChatRelation::ParentChild
    );
    assert_eq!(
        validate_node_chat_route(&d12, &d13).unwrap(),
        ChatRelation::ParentChild
    );

    assert_eq!(
        validate_node_chat_route(&d13, &cap1).unwrap_err().code,
        ErrorCode::Forbidden,
        "13th deep child must never reach Captain directly"
    );
    assert_eq!(
        validate_node_chat_route(&d2_a, &cap1).unwrap_err().code,
        ErrorCode::Forbidden,
        "grandchild must not skip parent to reach Captain"
    );
    assert_eq!(
        validate_node_chat_route(&d2_a, &d2_cousin)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "cousins with different parents must not cross-chat"
    );
}

#[test]
fn shared_workspace_rel_path_blocks_traversal_escapes() {
    assert_eq!(
        validate_shared_rel_path("specs/api.md").unwrap(),
        "specs/api.md"
    );
    assert_eq!(
        validate_shared_rel_path("./notes.txt").unwrap(),
        "notes.txt"
    );
    for bad in ["../secret", "a/../../etc/passwd", "/etc/passwd", "a\\b", ""] {
        assert!(
            validate_shared_rel_path(bad).is_err(),
            "must reject {bad:?}"
        );
    }
}

#[test]
fn captain_to_captain_messaging_enforces_hop_limit_and_cycle_fence() {
    let ws = WorkspaceId::default_workspace();
    let m1 = MissionId::parse("m-1").unwrap();
    let m2 = MissionId::parse("m-2").unwrap();
    let m3 = MissionId::parse("m-3").unwrap();
    let cap = Principal::captain(ws, "tok-1", m1.clone());

    assert_eq!(
        validate_mission_message(MissionStatus::Active, Some(&m1), &m2, 0, &[], &cap).unwrap(),
        1
    );
    assert_eq!(
        validate_mission_message(MissionStatus::Active, Some(&m1), &m1, 0, &[], &cap)
            .unwrap_err()
            .code,
        ErrorCode::MessageLoopBlocked
    );
    assert_eq!(
        validate_mission_message(
            MissionStatus::Active,
            Some(&m2),
            &m1,
            1,
            std::slice::from_ref(&m1),
            &cap
        )
        .unwrap_err()
        .code,
        ErrorCode::MessageLoopBlocked
    );
    assert_eq!(
        validate_mission_message(
            MissionStatus::Active,
            Some(&m2),
            &m3,
            MAX_MESSAGE_HOPS,
            &[],
            &cap
        )
        .unwrap_err()
        .code,
        ErrorCode::MessageLoopBlocked
    );
    assert_eq!(
        validate_mission_message(MissionStatus::Archived, Some(&m1), &m2, 0, &[], &cap)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
}

#[test]
fn file_overlap_detection_ignores_terminal_workers() {
    let w1 = WorkerId::parse("w-1").unwrap();
    let w2 = WorkerId::parse("w-2").unwrap();
    let w3 = WorkerId::parse("w-3").unwrap();
    let f1 = vec!["src/auth.rs".to_string(), "src/lib.rs".to_string()];
    let f2 = vec!["src/auth.rs".to_string()];
    let f3 = vec!["src/lib.rs".to_string()];

    let overlaps = detect_file_overlaps(&[
        (w1.clone(), WorkerState::Running, f1.as_slice()),
        (w2.clone(), WorkerState::ReadyForReview, f2.as_slice()),
        (w3, WorkerState::Merged, f3.as_slice()),
    ]);
    assert_eq!(overlaps.get(&w1), Some(&vec![w2.clone()]));
    assert_eq!(overlaps.get(&w2), Some(&vec![w1]));
}

#[test]
fn url_transport_allows_loopback_http_and_rejects_remote_http() {
    assert!(validate_cli_url("http://127.0.0.1:7710").is_ok());
    assert!(validate_cli_url("http://localhost:7710").is_ok());
    assert!(validate_cli_url("http://[::1]:7710").is_ok());
    assert!(validate_cli_url("https://devbox.internal:7710").is_ok());
    assert_eq!(
        validate_cli_url("http://10.0.0.5:7710").unwrap_err().code,
        ErrorCode::TransportInsecure
    );
    assert_eq!(
        validate_cli_url("http://devbox.internal:7710")
            .unwrap_err()
            .code,
        ErrorCode::TransportInsecure
    );
    assert_eq!(
        validate_cli_url("https://user:pass@devbox.internal:7710")
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn secret_redactor_strips_tokens_headers_paths_and_emails() {
    let bearer_tok = ["cpt", "tok", "secret123456"].join("_");
    let api_tok = ["sk", "or", "v1", "abcdef987654"].join("-");
    let raw = format!(
        "Authorization: Bearer {bearer_tok}\napi={api_tok}\nrepo=/home/alice/src/app user=alice@example.com\n"
    );
    let redacted = redact_secrets(&raw);
    assert!(!redacted.contains("secret123456"));
    assert!(!redacted.contains("abcdef987654"));
    assert!(!redacted.contains("/home/alice"));
    assert!(!redacted.contains("alice@example.com"));
    assert!(redacted.contains("/home/<user>"));
    assert!(redacted.contains("[REDACTED]"));
}

#[test]
fn pow_roundtrip_and_tamper_rejection() {
    let nonce = "nonce-captain-test-1";
    let sol = solve_pow(nonce, 12).expect("pow solution");
    assert!(verify_pow(nonce, &sol, 12));
    assert!(!verify_pow("other-nonce", &sol, 12));
    assert!(!verify_pow(nonce, "", 12));
}

#[test]
fn stream_parser_handles_structured_and_hostile_inputs() {
    let init = r#"{"type":"system","session_id":"sess-claude-01"}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Claude, init),
        Some(StreamEvent::SessionStarted {
            session_id: "sess-claude-01".to_string()
        })
    );
    let done = r#"{"type":"result","result":"Updated 2 files"}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Codex, done),
        Some(StreamEvent::Completed {
            summary: "Updated 2 files".to_string()
        })
    );

    let hostile_cases = [
        "",
        "not json at all",
        "{}",
        "{\"type\":\"text\",\"text\":\"\u{202E}evil\0text\"}",
        &"x".repeat(300_000),
    ];
    for case in hostile_cases {
        let parsed = parse_stream_line(ProviderPlan::OpenRouter, case);
        if let Some(StreamEvent::Progress { text }) = parsed {
            assert!(!text.contains('\0'));
            assert!(!text.contains('\u{202E}'));
        }
    }
}

#[test]
fn path_validation_protocol_header_and_clock_seam() {
    assert_eq!(
        MissionId::parse("../etc").unwrap_err().code,
        ErrorCode::WorktreeEscape
    );
    let rel = validate_worktree_rel_path(
        &MissionId::parse("m-1").unwrap(),
        &WorkerId::parse("w-2").unwrap(),
    )
    .unwrap();
    assert_eq!(rel, ".helmroom/worktrees/m-1/w-2");
    assert_eq!(
        sanitize_user_text("goal", "hi\u{202E}there", 128)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert!(validate_protocol_header(Some(&PROTOCOL_VERSION.to_string())).is_ok());
    assert_eq!(
        validate_protocol_header(Some("99")).unwrap_err().code,
        ErrorCode::ProtocolMismatch
    );
    let clock = FixedClock::new(1_700_000_000);
    clock.advance(42);
    assert_eq!(clock.now().unix_secs(), 1_700_000_042);
}

#[test]
fn stream_parser_extracts_replies_and_usage_across_all_harnesses() {
    let claude_msg = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"..."},{"type":"text","text":"Hello from Claude!"}],"usage":{"input_tokens":120,"output_tokens":45,"cache_read_input_tokens":800}}}"#;
    let parsed_claude = parse_stream_frame(ProviderPlan::Claude, claude_msg);
    assert!(!parsed_claude.is_turn_summary);
    assert_eq!(
        parsed_claude.event,
        Some(StreamEvent::Progress {
            text: "Hello from Claude!".to_string()
        })
    );
    let u = parsed_claude.usage.expect("claude usage");
    assert_eq!(u.input_tokens, 120);
    assert_eq!(u.output_tokens, 45);
    assert_eq!(u.cache_read_tokens, 800);
    assert_eq!(u.context_footprint(), 965);

    let claude_err = r#"{"type":"result","is_error":true,"result":"Invalid OAuth token"}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Claude, claude_err),
        Some(StreamEvent::Failed {
            reason: "Invalid OAuth token".to_string()
        })
    );
    let claude_errors_arr = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["Model claude-sonnet-5-5 is unavailable"]}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Claude, claude_errors_arr),
        Some(StreamEvent::Failed {
            reason: "Model claude-sonnet-5-5 is unavailable".to_string()
        })
    );
    let claude_empty_err = r#"{"type":"result","is_error":true}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Claude, claude_empty_err),
        Some(StreamEvent::Failed {
            reason: String::new()
        })
    );

    let codex_item = r#"{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"Hello from Codex!"}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Codex, codex_item),
        Some(StreamEvent::Progress {
            text: "Hello from Codex!".to_string()
        })
    );
    let codex_turn_done = r#"{"type":"turn.completed","usage":{"input_tokens":200,"cached_input_tokens":150,"output_tokens":30}}"#;
    let parsed_codex_done = parse_stream_frame(ProviderPlan::Codex, codex_turn_done);
    assert!(parsed_codex_done.is_turn_summary);
    assert_eq!(parsed_codex_done.event, None);
    let cu = parsed_codex_done.usage.expect("codex usage");
    assert_eq!(
        cu.input_tokens, 50,
        "codex cached_input_tokens must be subtracted from uncached input_tokens for accurate cache hit %"
    );
    assert_eq!(cu.cache_read_tokens, 150);
    assert_eq!(cu.output_tokens, 30);
    assert_eq!(cu.context_footprint(), 230);

    let agy_init = r#"{"event":"init","conversation_id":"agy-conv-99","init":{"cwd":"/tmp"}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Gemini, agy_init),
        Some(StreamEvent::SessionStarted {
            session_id: "agy-conv-99".to_string()
        })
    );
    let agy_delta = r#"{"event":"step_update","step_update":{"conversation_id":"agy-conv-99","step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"Hi from Neon","usage":{"input_tokens":500,"output_tokens":20,"thinking_tokens":180,"cache_read_tokens":300}}}"#;
    let parsed_agy_delta = parse_stream_frame(ProviderPlan::Gemini, agy_delta);
    assert!(parsed_agy_delta.is_delta);
    assert!(!parsed_agy_delta.is_turn_summary);
    assert_eq!(
        parsed_agy_delta.event,
        Some(StreamEvent::Progress {
            text: "Hi from Neon".to_string()
        })
    );
    let au = parsed_agy_delta.usage.expect("agy usage");
    assert_eq!(
        au.input_tokens, 200,
        "gemini cache_read_tokens must be subtracted from uncached input_tokens"
    );
    assert_eq!(au.reasoning_tokens, 180);
    assert_eq!(au.cache_read_tokens, 300);
    assert_eq!(au.context_footprint(), 520);

    let agy_result = r#"{"event":"result","result":{"conversation_id":"agy-conv-99","status":"SUCCESS","response":"Final Neon reply"}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Gemini, agy_result),
        Some(StreamEvent::Completed {
            summary: "Final Neon reply".to_string()
        })
    );
    let agy_err = r#"{"event":"result","result":{"conversation_id":"agy-conv-99","status":"ERROR","error":"authentication required"}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Gemini, agy_err),
        Some(StreamEvent::Failed {
            reason: "authentication required".to_string()
        })
    );

    let opencode_part = r#"{"type":"text","part":{"text":"Hello from OpenCode!"}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::OpenCode, opencode_part),
        Some(StreamEvent::Progress {
            text: "Hello from OpenCode!".to_string()
        })
    );

    let pi_end = r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Hello from Pi!"}]}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::OpenRouter, pi_end),
        Some(StreamEvent::Progress {
            text: "Hello from Pi!".to_string()
        })
    );

    let claude_tool = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"captain usage --json"}}]}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Claude, claude_tool),
        Some(StreamEvent::ToolUse {
            tool_name: "Bash".to_string()
        })
    );
    let agy_tool = r#"{"event":"step_update","step_update":{"conversation_id":"agy-conv-99","step_index":1,"state":"ACTIVE","step_type":"tool","tool_name":"run_command"}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Gemini, agy_tool),
        Some(StreamEvent::ToolUse {
            tool_name: "run_command".to_string()
        })
    );
    let codex_tool = r#"{"type":"item.started","item":{"id":"i2","type":"command_execution"}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::Codex, codex_tool),
        Some(StreamEvent::ToolUse {
            tool_name: "shell".to_string()
        })
    );
    let opencode_tool = r#"{"type":"tool_use","part":{"tool":"read_file"}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::OpenCode, opencode_tool),
        Some(StreamEvent::ToolUse {
            tool_name: "read_file".to_string()
        })
    );
}

#[test]
fn system_prompt_command_builder_uses_native_flag_for_claude_and_preamble_for_others() {
    use helmroom_core::provider::{
        ReasoningEffort, build_resume_command_with_system, build_start_command_with_system,
    };

    let sys = "Captain rules: use captain worker spawn.";
    let claude_cmd = build_start_command_with_system(
        ProviderPlan::Claude,
        "claude-sonnet-4-6",
        ReasoningEffort::Medium,
        Some(sys),
        "Hello",
    );
    let flag_pos = claude_cmd
        .args
        .iter()
        .position(|a| a == "--append-system-prompt")
        .expect("claude must use --append-system-prompt");
    assert_eq!(
        claude_cmd.args.get(flag_pos + 1).map(String::as_str),
        Some(sys)
    );
    let ddash_pos = claude_cmd
        .args
        .iter()
        .position(|a| a == "--")
        .expect("claude -- delimiter");
    assert!(flag_pos + 1 < ddash_pos);
    assert_eq!(claude_cmd.args.last().map(String::as_str), Some("Hello"));

    let claude_resume = build_resume_command_with_system(
        ProviderPlan::Claude,
        "claude-sonnet-4-6",
        ReasoningEffort::Medium,
        "sess-legacy-1",
        Some(sys),
        "What is Captain?",
    );
    assert!(
        claude_resume.args.iter().any(|a| a == "--resume")
            && claude_resume
                .args
                .iter()
                .any(|a| a == "--append-system-prompt"),
        "unbriefed resumed claude session must receive --append-system-prompt"
    );

    let codex_resume = build_resume_command_with_system(
        ProviderPlan::Codex,
        "gpt-5.4",
        ReasoningEffort::Medium,
        "thread-legacy-1",
        Some(sys),
        "What is Captain?",
    );
    assert!(
        codex_resume
            .args
            .last()
            .is_some_and(|p| p.contains("<helmroom_system>") && p.ends_with("What is Captain?")),
        "unbriefed resumed codex session must prepend <helmroom_system> once"
    );

    for plan in [
        ProviderPlan::Codex,
        ProviderPlan::Gemini,
        ProviderPlan::Grok,
        ProviderPlan::OpenCode,
        ProviderPlan::OpenCodeGo,
        ProviderPlan::OpenRouter,
    ] {
        let cmd = build_start_command_with_system(
            plan,
            "test-model",
            ReasoningEffort::Medium,
            Some(sys),
            "Hello",
        );
        let prompt_arg = cmd
            .args
            .iter()
            .find(|a| a.contains("<helmroom_system>"))
            .expect("prompt arg with system preamble");
        assert!(
            prompt_arg.contains("<helmroom_system>") && prompt_arg.contains(sys),
            "{plan:?} must embed <helmroom_system> preamble in fresh prompt"
        );
        assert!(prompt_arg.ends_with("Hello"));
    }
}

#[test]
fn grok_provider_catalog_commands_and_stream_json_invariants() {
    use helmroom_core::provider::{
        build_resume_command_with_profile, catalog_models, default_model_for,
        harness_allowed_efforts,
    };

    assert_eq!(ProviderPlan::Grok.id(), "grok");
    assert_eq!(ProviderPlan::Grok.display_name(), "Grok");
    assert_eq!(ProviderPlan::Grok.binary_name(), "grok");
    assert_eq!(ProviderPlan::Grok.harness_label(), "Grok Build");
    assert_eq!(
        ProviderPlan::Grok.install_hint(),
        "curl -fsSL https://x.ai/cli/install.sh | bash"
    );
    for alias in ["grok", "xai", "grok-build", "grok_build", "GROK"] {
        assert_eq!(
            ProviderPlan::parse(alias).expect("parse grok"),
            ProviderPlan::Grok
        );
    }
    assert_eq!(
        harness_allowed_efforts(ProviderPlan::Grok),
        &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ]
    );
    let catalog = catalog_models(ProviderPlan::Grok);
    assert_eq!(catalog.len(), 3);
    assert_eq!(default_model_for(ProviderPlan::Grok).id, "grok-4.7");
    assert_eq!(catalog[0].id, "grok-4.7");
    assert_eq!(catalog[0].display_name, "Grok 4.7");
    assert_eq!(catalog[0].context_window, 256_000);
    assert_eq!(catalog[0].default_effort, ReasoningEffort::High);
    assert_eq!(catalog[1].id, "grok-4.6");
    assert_eq!(catalog[2].id, "grok-4.5");

    let start_cmd = build_start_command_with_profile(
        ProviderPlan::Grok,
        "grok-4.7",
        ReasoningEffort::High,
        "summarize repo",
    );
    assert_eq!(start_cmd.program, "grok");
    assert_eq!(
        start_cmd.args,
        vec![
            "-p",
            "summarize repo",
            "--output-format",
            "stream-json",
            "-m",
            "grok-4.7",
            "--reasoning-effort",
            "high",
            "--permission-mode",
            "bypassPermissions",
            "--always-approve",
            "--no-memory",
            "--no-subagents",
        ]
    );

    let resume_max = build_resume_command_with_profile(
        ProviderPlan::Grok,
        "grok-4.6",
        ReasoningEffort::Max,
        "sess-grok-1",
        "keep going",
    );
    assert_eq!(
        resume_max.args,
        vec![
            "-r",
            "sess-grok-1",
            "-p",
            "keep going",
            "--output-format",
            "stream-json",
            "-m",
            "grok-4.6",
            "--reasoning-effort",
            "xhigh",
            "--permission-mode",
            "bypassPermissions",
            "--always-approve",
            "--no-memory",
            "--no-subagents",
        ]
    );

    for clamped in [ReasoningEffort::Off, ReasoningEffort::Minimal] {
        let cmd = build_start_command_with_profile(ProviderPlan::Grok, "grok-4.7", clamped, "hi");
        let idx = cmd
            .args
            .iter()
            .position(|a| a == "--reasoning-effort")
            .expect("reasoning effort flag");
        assert_eq!(cmd.args.get(idx + 1).map(String::as_str), Some("low"));
    }

    let noise = parse_stream_frame(
        ProviderPlan::Grok,
        "Hooks loaded with 2 errors. See /hooks or grok inspect.",
    );
    assert!(noise.event.is_none());
    assert!(noise.usage.is_none());
    assert!(noise.session_id.is_none());

    let init = parse_stream_frame(
        ProviderPlan::Grok,
        r#"{"type":"system","subtype":"init","apiKeySource":"login","cwd":"/tmp/w","session_id":"uuid-grok-1","model":"grok-4.7","permissionMode":"default"}"#,
    );
    assert_eq!(
        init.event,
        Some(StreamEvent::SessionStarted {
            session_id: "uuid-grok-1".to_string()
        })
    );
    assert_eq!(init.session_id.as_deref(), Some("uuid-grok-1"));

    let thinking = parse_stream_frame(
        ProviderPlan::Grok,
        r#"{"type":"thinking","subtype":"delta","text":"private chain of thought","session_id":"uuid-grok-1"}"#,
    );
    assert!(
        thinking.event.is_none(),
        "thinking delta must never emit visible progress text"
    );
    assert_eq!(thinking.session_id.as_deref(), Some("uuid-grok-1"));

    let assistant = parse_stream_frame(
        ProviderPlan::Grok,
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Draft answer"}]},"sessionId":"uuid-grok-camel"}"#,
    );
    assert_eq!(
        assistant.event,
        Some(StreamEvent::Progress {
            text: "Draft answer".to_string()
        })
    );
    assert_eq!(assistant.session_id.as_deref(), Some("uuid-grok-camel"));

    let result_camel = parse_stream_frame(
        ProviderPlan::Grok,
        r#"{"type":"result","subtype":"success","duration_ms":3049,"is_error":false,"result":"Final Grok answer","session_id":"uuid-grok-1","usage":{"inputTokens":5695,"outputTokens":30,"cacheReadTokens":7808,"cacheWriteTokens":0,"reasoningTokens":28}}"#,
    );
    assert!(result_camel.is_turn_summary);
    assert_eq!(result_camel.session_id.as_deref(), Some("uuid-grok-1"));
    assert_eq!(
        result_camel.event,
        Some(StreamEvent::Completed {
            summary: "Final Grok answer".to_string()
        })
    );
    let u_camel = result_camel.usage.expect("camelCase usage");
    assert_eq!(u_camel.input_tokens, 5_695);
    assert_eq!(u_camel.output_tokens, 30);
    assert_eq!(u_camel.cache_read_tokens, 7_808);
    assert_eq!(u_camel.cache_write_tokens, 0);
    assert_eq!(u_camel.reasoning_tokens, 28);
    assert_eq!(u_camel.context_footprint(), 13_533);

    let result_snake = parse_stream_frame(
        ProviderPlan::Grok,
        r#"{"type":"result","subtype":"success","is_error":false,"result":"Snake ok","sessionId":"uuid-snake","usage":{"input_tokens":1200,"output_tokens":90,"cache_read_input_tokens":4000,"cache_creation_input_tokens":150,"reasoning_tokens":45}}"#,
    );
    assert_eq!(result_snake.session_id.as_deref(), Some("uuid-snake"));
    let u_snake = result_snake.usage.expect("snake_case usage");
    assert_eq!(u_snake.input_tokens, 1_200);
    assert_eq!(u_snake.output_tokens, 90);
    assert_eq!(u_snake.cache_read_tokens, 4_000);
    assert_eq!(u_snake.cache_write_tokens, 150);
    assert_eq!(u_snake.reasoning_tokens, 45);

    let result_err = parse_stream_frame(
        ProviderPlan::Grok,
        r#"{"type":"result","subtype":"error","is_error":true,"result":"Quota exceeded for Grok","session_id":"uuid-grok-1"}"#,
    );
    assert_eq!(
        result_err.event,
        Some(StreamEvent::Failed {
            reason: "Quota exceeded for Grok".to_string()
        })
    );
}

#[test]
fn six_provider_usage_parsing_and_cost_invariants() {
    use helmroom_core::provider::{estimate_cost_micros, parse_stream_frame};

    let claude_main = r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"msg_main_1","role":"assistant","content":[{"type":"text","text":"Working"}],"usage":{"input_tokens":120,"cache_read_input_tokens":18000,"cache_creation_input_tokens":400,"output_tokens":350}}}"#;
    let f_cm = parse_stream_frame(ProviderPlan::Claude, claude_main);
    assert!(f_cm.usage_is_step_final);
    assert!(f_cm.usage_updates_context);
    assert_eq!(f_cm.usage_dedup_id.as_deref(), Some("msg:msg_main_1"));
    let u_cm = f_cm.usage.expect("claude main usage");
    assert_eq!(u_cm.context_footprint(), 18_870);

    let claude_sub = r#"{"type":"assistant","parent_tool_use_id":"toolu_01","message":{"id":"msg_sub_1","role":"assistant","content":[{"type":"text","text":"Sub"}],"usage":{"input_tokens":40,"cache_read_input_tokens":600,"output_tokens":90}}}"#;
    let f_cs = parse_stream_frame(ProviderPlan::Claude, claude_sub);
    assert!(f_cs.usage_is_step_final);
    assert!(!f_cs.usage_updates_context);

    let codex_done = r#"{"type":"turn.completed","usage":{"input_tokens":11900000,"cached_input_tokens":11200000,"output_tokens":177599,"reasoning_output_tokens":28365}}"#;
    let f_cx = parse_stream_frame(ProviderPlan::Codex, codex_done);
    assert!(f_cx.is_turn_summary);
    assert!(!f_cx.usage_is_step_final);
    assert!(!f_cx.usage_updates_context);
    let u_cx = f_cx.usage.expect("codex usage");
    assert_eq!(u_cx.input_tokens, 700_000);
    assert_eq!(u_cx.cache_read_tokens, 11_200_000);
    assert_eq!(u_cx.output_tokens, 177_599);
    assert_eq!(u_cx.reasoning_tokens, 28_365);

    let agy_step = r#"{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"Answer","usage":{"input_tokens":10302,"output_tokens":582,"thinking_tokens":551,"cache_read_tokens":8113,"total_tokens":10884}}}"#;
    let f_as = parse_stream_frame(ProviderPlan::Gemini, agy_step);
    assert!(f_as.usage_is_step_final);
    assert!(f_as.usage_updates_context);
    assert_eq!(f_as.usage_dedup_id.as_deref(), Some("step:3"));
    let u_as = f_as.usage.expect("agy step usage");
    assert_eq!(u_as.input_tokens, 2_189);
    assert_eq!(u_as.cache_read_tokens, 8_113);
    assert_eq!(u_as.output_tokens, 582);
    assert_eq!(u_as.reasoning_tokens, 551);
    assert_eq!(u_as.context_footprint(), 10_884);

    let agy_ckpt = r#"{"event":"step_update","step_update":{"step_index":4,"state":"DONE","step_type":"checkpoint","usage":{"input_tokens":116,"output_tokens":7,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":123}}}"#;
    let f_ac = parse_stream_frame(ProviderPlan::Gemini, agy_ckpt);
    assert!(f_ac.usage_is_step_final);
    assert!(!f_ac.usage_updates_context);

    for oc_plan in [ProviderPlan::OpenCode, ProviderPlan::OpenCodeGo] {
        let oc_step = r#"{"type":"step_finish","part":{"id":"prt_1","tokens":{"input":1000,"output":120,"reasoning":480,"cache":{"read":3000,"write":200}}}}"#;
        let f_oc = parse_stream_frame(oc_plan, oc_step);
        assert!(f_oc.usage_is_step_final);
        assert!(f_oc.usage_updates_context);
        assert_eq!(f_oc.usage_dedup_id.as_deref(), Some("part:prt_1"));
        let u_oc = f_oc.usage.expect("opencode step usage");
        assert_eq!(u_oc.input_tokens, 1_000);
        assert_eq!(u_oc.output_tokens, 600);
        assert_eq!(u_oc.reasoning_tokens, 480);
        assert_eq!(u_oc.cache_read_tokens, 3_000);
        assert_eq!(u_oc.cache_write_tokens, 200);
        assert_eq!(u_oc.context_footprint(), 4_800);
    }

    let pi_end = r#"{"type":"message_end","message":{"role":"assistant","timestamp":1733234405000,"content":[{"type":"text","text":"Done"}],"usage":{"input":1200,"output":300,"reasoning":210,"cacheRead":8000,"cacheWrite":500,"totalTokens":10000}}}"#;
    let f_pi = parse_stream_frame(ProviderPlan::OpenRouter, pi_end);
    assert!(f_pi.usage_is_step_final);
    assert!(f_pi.usage_updates_context);
    assert_eq!(f_pi.usage_dedup_id.as_deref(), Some("ts:1733234405000"));
    let u_pi = f_pi.usage.expect("pi usage");
    assert_eq!(u_pi.input_tokens, 1_200);
    assert_eq!(u_pi.output_tokens, 300);
    assert_eq!(u_pi.reasoning_tokens, 210);
    assert_eq!(u_pi.cache_read_tokens, 8_000);
    assert_eq!(u_pi.cache_write_tokens, 500);
    assert_eq!(u_pi.context_footprint(), 10_000);

    let pi_upd = r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"Do"},"message":{"role":"assistant","usage":{"input":1200,"output":10,"cacheRead":8000}}}"#;
    let f_pu = parse_stream_frame(ProviderPlan::OpenRouter, pi_upd);
    assert!(!f_pu.usage_is_step_final);
    assert!(!f_pu.usage_updates_context);

    let c_without_reas = estimate_cost_micros(
        ProviderPlan::Gemini,
        "gemini-neon",
        1_000,
        1_000,
        0,
        5_000,
        0,
    );
    let c_with_reas = estimate_cost_micros(
        ProviderPlan::Gemini,
        "gemini-neon",
        1_000,
        1_000,
        800,
        5_000,
        0,
    );
    assert_eq!(
        c_without_reas, c_with_reas,
        "reasoning tokens are already included in output_tokens and must not be double-billed"
    );
}

#[test]
fn full_size_streamed_replies_are_not_truncated_or_dropped() {
    // Newlines double in size when JSON-escaped, so this also covers the line cap.
    let reply = "ab\n".repeat(MAX_MESSAGE_BODY_BYTES / 3);
    let line = serde_json::json!({ "type": "result", "result": reply }).to_string();
    let Some(StreamEvent::Completed { summary }) = parse_stream_line(ProviderPlan::Claude, &line)
    else {
        panic!("expected a completed reply");
    };
    assert_eq!(summary, reply.trim());
}

#[test]
fn events_without_run_status_keep_their_old_shape() {
    let raw = serde_json::json!({
        "seq": 1, "workspace_id": "default", "mission_id": null, "worker_id": null,
        "actor_type": "system", "actor_id": "s", "kind": "k", "summary": "s", "created_at": 5
    });
    let event: helmroom_core::types::Event =
        serde_json::from_value(raw).expect("old payload parses");
    assert!(event.run_status.is_none());
    let encoded = serde_json::to_value(&event).expect("encode");
    assert!(encoded.get("run_status").is_none());
}

#[test]
fn opencode_commands_only_use_flags_from_opencode_run_help() {
    // Flags listed by `opencode run --help` (v2.6.3).
    const RUN_FLAGS: &[&str] = &[
        "--continue",
        "--session",
        "--fork",
        "--worktree",
        "--model",
        "--agent",
        "--format",
        "--file",
        "--title",
        "--archived",
        "--thinking",
        "--auto",
    ];
    let model_arg = |args: &[String]| {
        args.windows(2)
            .find(|w| w[0] == "--model")
            .map(|w| w[1].clone())
    };
    let message = "--looks-like-a-flag";
    for plan in [ProviderPlan::OpenCode, ProviderPlan::OpenCodeGo] {
        for effort in [
            ReasoningEffort::Off,
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ] {
            for model in ["", "opencode-go/grok-4.7", "opencode-go/grok-4.7#low"] {
                for cmd in [
                    build_start_command_with_profile(plan, model, effort, message),
                    build_resume_command_with_profile(plan, model, effort, "ses_1", message),
                ] {
                    assert_eq!(cmd.program, "opencode");
                    assert_eq!(cmd.args[0], "run");
                    let split = cmd.args.len() - 2;
                    assert_eq!(cmd.args[split..], ["--", message]);
                    for flag in cmd.args[..split].iter().filter(|a| a.starts_with('-')) {
                        assert!(RUN_FLAGS.contains(&flag.as_str()), "unknown flag {flag}");
                    }
                    let expected = match (model, effort) {
                        ("", _) => None,
                        (m, ReasoningEffort::Off) => Some(m.to_string()),
                        (m, _) if m.contains('#') => Some(m.to_string()),
                        (m, e) => Some(format!("{m}#{}", e.as_str())),
                    };
                    assert_eq!(model_arg(&cmd.args), expected);
                }
            }
        }
    }
    let bare = build_start_command_with_profile(
        ProviderPlan::OpenCodeGo,
        "grok-4.7",
        ReasoningEffort::High,
        "hi",
    );
    assert_eq!(
        model_arg(&bare.args).as_deref(),
        Some("opencode-go/grok-4.7#high")
    );
}

#[test]
fn cache_ttl_comes_only_from_claude_cache_creation() {
    let usage = |one_hour: u64, five_min: u64| {
        format!(
            r#"{{"input_tokens":2,"cache_creation_input_tokens":936,"cache_read_input_tokens":142670,"cache_creation":{{"ephemeral_5m_input_tokens":{five_min},"ephemeral_1h_input_tokens":{one_hour}}}}}"#
        )
    };
    let ttl = |plan: ProviderPlan, line: &str| {
        parse_stream_frame(plan, line)
            .usage
            .expect("usage")
            .cache_ttl_secs
    };
    for (one_hour, five_min, expected) in [
        (936, 0, Some(3_600)),
        (0, 936, Some(300)),
        (1, 935, Some(3_600)),
        (0, 0, None),
    ] {
        let u = usage(one_hour, five_min);
        let assistant = format!(
            r#"{{"type":"assistant","message":{{"id":"m1","role":"assistant","content":[],"usage":{u}}}}}"#
        );
        let result = format!(r#"{{"type":"result","result":"ok","usage":{u}}}"#);
        for line in [&assistant, &result] {
            assert_eq!(ttl(ProviderPlan::Claude, line), expected);
        }
        for plan in [
            ProviderPlan::Codex,
            ProviderPlan::Gemini,
            ProviderPlan::Grok,
            ProviderPlan::OpenCode,
            ProviderPlan::OpenCodeGo,
            ProviderPlan::OpenRouter,
        ] {
            assert_eq!(ttl(plan, &result), None, "{plan:?} publishes no lifetime");
        }
    }
    let no_breakdown = r#"{"type":"result","result":"ok","usage":{"input_tokens":2,"cache_creation_input_tokens":936}}"#;
    assert_eq!(ttl(ProviderPlan::Claude, no_breakdown), None);
}

#[test]
fn messages_that_look_like_cli_syntax_reach_every_provider_as_text() {
    let effort = ReasoningEffort::High;
    for plan in ProviderPlan::ALL {
        for msg in [
            "- first\n- second",
            "--help",
            "-",
            "@alice look",
            "review",
            "plain",
        ] {
            for cmd in [
                build_start_command_with_profile(plan, "m", effort, msg),
                build_resume_command_with_profile(plan, "m", effort, "sess-1", msg),
            ] {
                let at = cmd
                    .args
                    .iter()
                    .rposition(|a| a.trim_start_matches('\n') == msg)
                    .unwrap_or_else(|| panic!("{plan:?} lost {msg:?}: {:?}", cmd.args));
                let sent = &cmd.args[at];
                let after_separator = at > 0 && cmd.args[at - 1] == "--";
                if matches!(
                    plan,
                    ProviderPlan::Codex | ProviderPlan::Grok | ProviderPlan::OpenRouter
                ) {
                    assert!(
                        after_separator || !sent.starts_with('-'),
                        "{plan:?}: {sent:?}"
                    );
                }
                if plan == ProviderPlan::OpenRouter {
                    assert!(!sent.starts_with('@'), "pi would attach a file: {sent:?}");
                }
                if plan == ProviderPlan::Codex {
                    assert_ne!(sent, "review", "codex would run its review subcommand");
                }
                if msg == "plain" {
                    assert_eq!(sent, msg);
                }
            }
        }
    }
}

#[test]
fn claude_subagent_frames_never_end_or_overwrite_the_main_turn() {
    let sub = |stop: &str, content: &str| {
        format!(
            r#"{{"type":"assistant","parent_tool_use_id":"toolu_1","message":{{"id":"s","role":"assistant","stop_reason":"{stop}","content":[{content}]}}}}"#
        )
    };
    let text = r#"{"type":"text","text":"sub done"}"#;
    let tool = r#"{"type":"tool_use","id":"t","name":"Bash","input":{}}"#;

    let done = parse_stream_frame(ProviderPlan::Claude, &sub("end_turn", text));
    assert!(!done.turn_ended);
    assert_eq!(done.event, None);

    let working = parse_stream_frame(ProviderPlan::Claude, &sub("tool_use", tool));
    assert!(working.starts_tool);

    let main = format!(
        r#"{{"type":"assistant","message":{{"id":"m","role":"assistant","stop_reason":"tool_use","content":[{text},{tool}]}}}}"#
    );
    let mixed = parse_stream_frame(ProviderPlan::Claude, &main);
    assert!(mixed.starts_tool && !mixed.turn_ended);
    assert!(matches!(mixed.event, Some(StreamEvent::Progress { .. })));
}

#[test]
fn pi_reports_tool_calls_and_model_errors() {
    let tool = r#"{"type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":"ls"}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::OpenRouter, tool),
        Some(StreamEvent::ToolUse {
            tool_name: "bash".to_string()
        })
    );
    let failed = r#"{"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"402 credits"}}"#;
    assert_eq!(
        parse_stream_line(ProviderPlan::OpenRouter, failed),
        Some(StreamEvent::Failed {
            reason: "402 credits".to_string()
        })
    );
}
