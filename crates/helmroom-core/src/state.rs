use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::auth::{Principal, Scope};
use crate::error::{CaptainError, ErrorCode};
use crate::types::{ChatRelation, MissionId, MissionStatus, WorkerId};

pub const MAX_MESSAGE_HOPS: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerState {
    Queued,
    Running,
    NeedsHuman,
    ReadyForReview,
    Merged,
    Aborted,
    Failed,
}

impl WorkerState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::NeedsHuman => "needs_human",
            Self::ReadyForReview => "ready_for_review",
            Self::Merged => "merged",
            Self::Aborted => "aborted",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "needs_human" => Ok(Self::NeedsHuman),
            "ready_for_review" => Ok(Self::ReadyForReview),
            "merged" => Ok(Self::Merged),
            "aborted" => Ok(Self::Aborted),
            "failed" => Ok(Self::Failed),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown worker state: {raw}"),
                "Use one of: queued, running, needs_human, ready_for_review, merged, aborted, failed.",
            )),
        }
    }

    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Merged | Self::Aborted | Self::Failed)
    }

    #[must_use]
    pub const fn holds_worktree(self) -> bool {
        !self.is_terminal()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerTransition {
    Start,
    AskHuman,
    FinishWork,
    Steer,
    Merge,
    Abort,
    Fail,
}

pub fn apply_worker_transition(
    current: WorkerState,
    transition: WorkerTransition,
    principal: &Principal,
) -> Result<WorkerState, CaptainError> {
    if current.is_terminal() {
        return Err(CaptainError::new(
            ErrorCode::InvalidTransition,
            format!("Worker is already in terminal state '{}'", current.as_str()),
            "Spawn a new worker if additional changes are needed.",
        ));
    }

    match (current, transition) {
        (WorkerState::Queued, WorkerTransition::Start) => Ok(WorkerState::Running),
        (WorkerState::Running, WorkerTransition::AskHuman) => {
            principal.require_scope(Scope::InboxAsk)?;
            Ok(WorkerState::NeedsHuman)
        }
        (WorkerState::Running, WorkerTransition::FinishWork) => Ok(WorkerState::ReadyForReview),
        (WorkerState::NeedsHuman | WorkerState::ReadyForReview, WorkerTransition::Steer) => {
            if principal.require_scope(Scope::WorkerSteer).is_err() {
                principal.require_scope(Scope::InboxReply)?;
            }
            Ok(WorkerState::Running)
        }
        (WorkerState::ReadyForReview, WorkerTransition::Merge) => {
            principal.require_human_merge()?;
            Ok(WorkerState::Merged)
        }
        (
            WorkerState::Queued
            | WorkerState::Running
            | WorkerState::NeedsHuman
            | WorkerState::ReadyForReview,
            WorkerTransition::Abort,
        ) => {
            principal.require_scope(Scope::WorkerStop)?;
            Ok(WorkerState::Aborted)
        }
        (
            WorkerState::Queued
            | WorkerState::Running
            | WorkerState::NeedsHuman
            | WorkerState::ReadyForReview,
            WorkerTransition::Fail,
        ) => Ok(WorkerState::Failed),
        (state, action) => Err(CaptainError::new(
            ErrorCode::InvalidTransition,
            format!(
                "Cannot apply {:?} while worker is '{}'",
                action,
                state.as_str()
            ),
            "Inspect worker status with `helmroom crewmate list` before retrying.",
        )),
    }
}

pub fn validate_mission_message(
    to_status: MissionStatus,
    from_mission: Option<&MissionId>,
    to_mission: &MissionId,
    hop_depth: u8,
    visited_missions: &[MissionId],
    principal: &Principal,
) -> Result<u8, CaptainError> {
    principal.require_scope(Scope::MissionMessage)?;

    if to_status != MissionStatus::Active {
        return Err(CaptainError::new(
            ErrorCode::Conflict,
            format!(
                "Target mission '{}' is '{}' and cannot accept messages",
                to_mission.as_str(),
                to_status.as_str()
            ),
            "Target an active mission or create a new mission.",
        ));
    }

    if let Some(src) = from_mission
        && src == to_mission
    {
        return Err(CaptainError::new(
            ErrorCode::MessageLoopBlocked,
            "A Captain mission cannot send a cross-mission message to itself.",
            "Steer a worker directly or send the message to a different mission ID.",
        ));
    }

    if visited_missions.iter().any(|m| m == to_mission) {
        return Err(CaptainError::new(
            ErrorCode::MessageLoopBlocked,
            format!(
                "Cyclic Captain-to-Captain message to '{}' blocked for this correlation thread.",
                to_mission.as_str()
            ),
            "Escalate to the human inbox with `helmroom inbox ask` instead of looping between Captains.",
        ));
    }

    let next_hop = if from_mission.is_some() {
        hop_depth.checked_add(1).ok_or_else(|| {
            CaptainError::new(
                ErrorCode::MessageLoopBlocked,
                "Message hop depth overflow.",
                "Start a fresh human directive instead of chaining more hops.",
            )
        })?
    } else {
        0
    };

    if next_hop > MAX_MESSAGE_HOPS {
        return Err(CaptainError::new(
            ErrorCode::MessageLoopBlocked,
            format!("Captain-to-Captain hop depth {next_hop} exceeds maximum {MAX_MESSAGE_HOPS}."),
            "Escalate to the human inbox so a human can decide the next step.",
        ));
    }

    Ok(next_hop)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatNodeRef {
    pub mission_id: MissionId,
    pub worker_id: Option<WorkerId>,
    pub parent_worker_id: Option<WorkerId>,
    pub depth: u32,
}

pub fn validate_node_chat_route(
    sender: &ChatNodeRef,
    target: &ChatNodeRef,
) -> Result<ChatRelation, CaptainError> {
    if sender.worker_id.is_none() && target.worker_id.is_none() {
        if sender.mission_id == target.mission_id {
            return Ok(ChatRelation::AgentReply);
        }
        return Ok(ChatRelation::PeerCaptain);
    }

    if sender.mission_id != target.mission_id {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            "Workers cannot chat across different Captain missions.",
            "Escalate to your direct parent so Captains can coordinate across missions.",
        ));
    }

    if sender.worker_id == target.worker_id {
        return Ok(ChatRelation::AgentReply);
    }

    let captain_to_direct_child = sender.worker_id.is_none()
        && target.worker_id.is_some()
        && target.parent_worker_id.is_none();
    let direct_child_to_captain = target.worker_id.is_none()
        && sender.worker_id.is_some()
        && sender.parent_worker_id.is_none();
    if captain_to_direct_child || direct_child_to_captain {
        return Ok(ChatRelation::ParentChild);
    }

    let worker_to_direct_child =
        sender.worker_id.is_some() && target.parent_worker_id == sender.worker_id;
    let direct_child_to_worker =
        target.worker_id.is_some() && sender.parent_worker_id == target.worker_id;
    if worker_to_direct_child || direct_child_to_worker {
        return Ok(ChatRelation::ParentChild);
    }

    if sender.worker_id.is_some()
        && target.worker_id.is_some()
        && sender.parent_worker_id == target.parent_worker_id
    {
        return Ok(ChatRelation::Sibling);
    }

    Err(CaptainError::new(
        ErrorCode::Forbidden,
        format!(
            "Scoped chat blocked: depth-{} node cannot message depth-{} node outside its direct parent, sibling, or child neighborhood.",
            sender.depth, target.depth
        ),
        "To preserve token context, message only your direct parent, siblings sharing the same parent, or your direct child workers.",
    ))
}

#[must_use]
pub fn detect_file_overlaps(
    workers: &[(WorkerId, WorkerState, &[String])],
) -> BTreeMap<WorkerId, Vec<WorkerId>> {
    let mut by_file: BTreeMap<&str, BTreeSet<&WorkerId>> = BTreeMap::new();
    for (wid, state, files) in workers {
        if !state.holds_worktree() {
            continue;
        }
        for path in *files {
            if !path.is_empty() {
                by_file.entry(path.as_str()).or_default().insert(wid);
            }
        }
    }

    let mut overlaps: BTreeMap<WorkerId, BTreeSet<WorkerId>> = BTreeMap::new();
    for holders in by_file.values() {
        if holders.len() < 2 {
            continue;
        }
        for &a in holders {
            for &b in holders {
                if a != b {
                    overlaps.entry(a.clone()).or_default().insert(b.clone());
                }
            }
        }
    }

    overlaps
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect()
}
