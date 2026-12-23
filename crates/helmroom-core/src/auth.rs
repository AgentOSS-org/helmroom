use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::error::{CaptainError, ErrorCode};
use crate::types::{MissionId, WorkerId, WorkspaceId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorType {
    Operator,
    Captain,
    Worker,
    ExternalAgent,
    System,
}

impl ActorType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Operator => "operator",
            Self::Captain => "captain",
            Self::Worker => "worker",
            Self::ExternalAgent => "agent",
            Self::System => "system",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw {
            "operator" => Ok(Self::Operator),
            "captain" => Ok(Self::Captain),
            "worker" => Ok(Self::Worker),
            "agent" | "external_agent" => Ok(Self::ExternalAgent),
            "system" => Ok(Self::System),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown actor_type: {raw}"),
                "Use one of: operator, captain, worker, agent, system.",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    MissionRead,
    MissionCreate,
    MissionMessage,
    MissionArchive,
    WorkerSpawn,
    WorkerRead,
    WorkerSteer,
    WorkerStop,
    WorkerMerge,
    InboxAsk,
    InboxRead,
    InboxReply,
    ChatSend,
    WorkspaceRead,
    WorkspaceWrite,
    AdminTokens,
    AdminAudit,
}

impl Scope {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MissionRead => "mission:read",
            Self::MissionCreate => "mission:create",
            Self::MissionMessage => "mission:message",
            Self::MissionArchive => "mission:archive",
            Self::WorkerSpawn => "worker:spawn",
            Self::WorkerRead => "worker:read",
            Self::WorkerSteer => "worker:steer",
            Self::WorkerStop => "worker:stop",
            Self::WorkerMerge => "worker:merge",
            Self::InboxAsk => "inbox:ask",
            Self::InboxRead => "inbox:read",
            Self::InboxReply => "inbox:reply",
            Self::ChatSend => "chat:send",
            Self::WorkspaceRead => "workspace:read",
            Self::WorkspaceWrite => "workspace:write",
            Self::AdminTokens => "admin:tokens",
            Self::AdminAudit => "admin:audit",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw {
            "mission:read" => Ok(Self::MissionRead),
            "mission:create" => Ok(Self::MissionCreate),
            "mission:message" => Ok(Self::MissionMessage),
            "mission:archive" => Ok(Self::MissionArchive),
            "worker:spawn" => Ok(Self::WorkerSpawn),
            "worker:read" => Ok(Self::WorkerRead),
            "worker:steer" => Ok(Self::WorkerSteer),
            "worker:stop" => Ok(Self::WorkerStop),
            "worker:merge" => Ok(Self::WorkerMerge),
            "inbox:ask" => Ok(Self::InboxAsk),
            "inbox:read" => Ok(Self::InboxRead),
            "inbox:reply" => Ok(Self::InboxReply),
            "chat:send" => Ok(Self::ChatSend),
            "workspace:read" => Ok(Self::WorkspaceRead),
            "workspace:write" => Ok(Self::WorkspaceWrite),
            "admin:tokens" => Ok(Self::AdminTokens),
            "admin:audit" => Ok(Self::AdminAudit),
            _ => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown scope: {raw}"),
                "Check allowed scopes in `helmroom doctor` or `docs/DESIGN.md`.",
            )),
        }
    }

    #[must_use]
    pub fn operator_scopes() -> BTreeSet<Self> {
        BTreeSet::from([
            Self::MissionRead,
            Self::MissionCreate,
            Self::MissionMessage,
            Self::MissionArchive,
            Self::WorkerSpawn,
            Self::WorkerRead,
            Self::WorkerSteer,
            Self::WorkerStop,
            Self::WorkerMerge,
            Self::InboxAsk,
            Self::InboxRead,
            Self::InboxReply,
            Self::ChatSend,
            Self::WorkspaceRead,
            Self::WorkspaceWrite,
            Self::AdminTokens,
            Self::AdminAudit,
        ])
    }

    #[must_use]
    pub fn captain_scopes() -> BTreeSet<Self> {
        BTreeSet::from([
            Self::MissionRead,
            Self::MissionMessage,
            Self::WorkerSpawn,
            Self::WorkerRead,
            Self::WorkerSteer,
            Self::WorkerStop,
            Self::InboxAsk,
            Self::InboxRead,
            Self::ChatSend,
            Self::WorkspaceRead,
            Self::WorkspaceWrite,
        ])
    }

    #[must_use]
    pub fn worker_scopes() -> BTreeSet<Self> {
        // why: workers may spawn and stop/destroy their own nested descendants, chat with local neighbors, and use the mission shared workspace, but never merge branches
        BTreeSet::from([
            Self::MissionRead,
            Self::WorkerRead,
            Self::WorkerSpawn,
            Self::WorkerStop,
            Self::InboxAsk,
            Self::ChatSend,
            Self::WorkspaceRead,
            Self::WorkspaceWrite,
        ])
    }

    #[must_use]
    pub fn external_agent_scopes() -> BTreeSet<Self> {
        BTreeSet::from([
            Self::MissionRead,
            Self::MissionCreate,
            Self::MissionMessage,
            Self::WorkerSpawn,
            Self::WorkerRead,
            Self::WorkerSteer,
            Self::WorkerStop,
            Self::InboxAsk,
            Self::InboxRead,
            Self::ChatSend,
            Self::WorkspaceRead,
            Self::WorkspaceWrite,
        ])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Principal {
    pub workspace_id: WorkspaceId,
    pub actor_type: ActorType,
    pub actor_id: String,
    pub token_id: Option<String>,
    pub mission_scope: Option<MissionId>,
    pub worker_scope: Option<WorkerId>,
    pub scopes: BTreeSet<Scope>,
}

impl Principal {
    #[must_use]
    pub fn operator(workspace_id: WorkspaceId, handle: impl Into<String>) -> Self {
        Self {
            workspace_id,
            actor_type: ActorType::Operator,
            actor_id: handle.into(),
            token_id: None,
            mission_scope: None,
            worker_scope: None,
            scopes: Scope::operator_scopes(),
        }
    }

    #[must_use]
    pub fn captain(
        workspace_id: WorkspaceId,
        token_id: impl Into<String>,
        mission_id: MissionId,
    ) -> Self {
        let actor_id = format!("captain:{}", mission_id.as_str());
        Self {
            workspace_id,
            actor_type: ActorType::Captain,
            actor_id,
            token_id: Some(token_id.into()),
            mission_scope: Some(mission_id),
            worker_scope: None,
            scopes: Scope::captain_scopes(),
        }
    }

    #[must_use]
    pub fn worker(
        workspace_id: WorkspaceId,
        token_id: impl Into<String>,
        mission_id: MissionId,
        worker_id: WorkerId,
    ) -> Self {
        let actor_id = format!("worker:{}", worker_id.as_str());
        Self {
            workspace_id,
            actor_type: ActorType::Worker,
            actor_id,
            token_id: Some(token_id.into()),
            mission_scope: Some(mission_id),
            worker_scope: Some(worker_id),
            scopes: Scope::worker_scopes(),
        }
    }

    #[must_use]
    pub fn external_agent(
        workspace_id: WorkspaceId,
        token_id: impl Into<String>,
        name: impl Into<String>,
        mut scopes: BTreeSet<Scope>,
    ) -> Self {
        // why: external agent tokens may never hold human-only branch merge or token admin privileges
        scopes.remove(&Scope::WorkerMerge);
        scopes.remove(&Scope::AdminTokens);
        Self {
            workspace_id,
            actor_type: ActorType::ExternalAgent,
            actor_id: name.into(),
            token_id: Some(token_id.into()),
            mission_scope: None,
            worker_scope: None,
            scopes,
        }
    }

    pub fn require_scope(&self, scope: Scope) -> Result<(), CaptainError> {
        if self.scopes.contains(&scope) {
            Ok(())
        } else {
            Err(CaptainError::new(
                ErrorCode::Forbidden,
                format!(
                    "{} '{}' lacks required scope '{}'",
                    self.actor_type.as_str(),
                    self.actor_id,
                    scope.as_str()
                ),
                "Use a human operator session or a token minted with the required scope.",
            ))
        }
    }

    pub fn require_human_merge(&self) -> Result<(), CaptainError> {
        if self.actor_type != ActorType::Operator || !self.scopes.contains(&Scope::WorkerMerge) {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                "Only a human operator may merge a worker branch.",
                "Review the diff in Helmroom and run `helmroom crewmate merge <worker_id>` as a signed-in human operator.",
            ));
        }
        Ok(())
    }

    pub fn require_human_admin(&self) -> Result<(), CaptainError> {
        if self.actor_type != ActorType::Operator || !self.scopes.contains(&Scope::AdminTokens) {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                "Only a human administrator may check updates, apply updates, or restart the daemon.",
                "Sign in as a human operator or authenticate with an operator admin token.",
            ));
        }
        Ok(())
    }

    pub fn require_mission_access(&self, mission_id: &MissionId) -> Result<(), CaptainError> {
        if let Some(scoped) = &self.mission_scope
            && scoped != mission_id
        {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                format!(
                    "Token is scoped to mission '{}' and cannot mutate mission '{}'",
                    scoped.as_str(),
                    mission_id.as_str()
                ),
                "Use `mission message` to communicate across missions instead of mutating another mission's workers.",
            ));
        }
        Ok(())
    }

    pub fn require_workspace(&self, workspace_id: &WorkspaceId) -> Result<(), CaptainError> {
        if &self.workspace_id != workspace_id {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                "Cross-workspace access is denied.",
                "Authenticate with a principal belonging to the target workspace.",
            ));
        }
        Ok(())
    }

    pub fn require_spawn_parent(
        &self,
        mission_id: &MissionId,
        parent_worker_id: Option<&WorkerId>,
    ) -> Result<(), CaptainError> {
        self.require_waterfall_spawn_parent(mission_id, parent_worker_id, &[])
    }

    pub fn require_waterfall_spawn_parent(
        &self,
        mission_id: &MissionId,
        parent_worker_id: Option<&WorkerId>,
        parent_ancestors: &[WorkerId],
    ) -> Result<(), CaptainError> {
        self.require_scope(Scope::WorkerSpawn)?;
        self.require_mission_access(mission_id)?;
        if self.actor_type == ActorType::Worker {
            let Some(own_worker) = &self.worker_scope else {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    "Worker token lacks worker_scope binding.",
                    "Use a properly scoped worker token to spawn child workers.",
                ));
            };
            let allowed = parent_worker_id == Some(own_worker)
                || parent_ancestors.iter().any(|anc| anc == own_worker);
            if !allowed {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    format!(
                        "Crewmate '{}' may only spawn children under itself or its own descendants, not under {:?}.",
                        own_worker.as_str(),
                        parent_worker_id.map(WorkerId::as_str)
                    ),
                    format!(
                        "Pass `--parent {}` (or a descendant crewmate ID) when spawning a nested sub-crewmate.",
                        own_worker.as_str()
                    ),
                ));
            }
        }
        Ok(())
    }

    pub fn require_waterfall_reassign(
        &self,
        mission_id: &MissionId,
        target_worker_id: &WorkerId,
        target_ancestors: &[WorkerId],
        new_parent_worker_id: Option<&WorkerId>,
        new_parent_ancestors: &[WorkerId],
    ) -> Result<(), CaptainError> {
        self.require_scope(Scope::WorkerSpawn)?;
        self.require_mission_access(mission_id)?;
        if self.actor_type == ActorType::Worker {
            let Some(own_worker) = &self.worker_scope else {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    "Crewmate token lacks worker_scope binding.",
                    "Use a properly scoped crewmate token to reassign descendant crewmates.",
                ));
            };
            if own_worker == target_worker_id
                || !target_ancestors.iter().any(|anc| anc == own_worker)
            {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    format!(
                        "Crewmate '{}' may only reassign its own descendants, not '{}'.",
                        own_worker.as_str(),
                        target_worker_id.as_str()
                    ),
                    "Only an ancestor crewmate, the mission Captain, or the operator may reassign this crewmate.",
                ));
            }
            let target_parent_allowed = new_parent_worker_id == Some(own_worker)
                || new_parent_ancestors.iter().any(|anc| anc == own_worker);
            if !target_parent_allowed {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    format!(
                        "Crewmate '{}' may only assign descendants under itself or within its own subtree, not under {:?}.",
                        own_worker.as_str(),
                        new_parent_worker_id.map(WorkerId::as_str)
                    ),
                    format!(
                        "Pass `--parent {}` or one of your descendant crewmate IDs.",
                        own_worker.as_str()
                    ),
                ));
            }
        }
        Ok(())
    }

    pub fn require_descendant_control(
        &self,
        mission_id: &MissionId,
        target_worker_id: &WorkerId,
        target_ancestors: &[WorkerId],
    ) -> Result<(), CaptainError> {
        self.require_scope(Scope::WorkerStop)?;
        self.require_mission_access(mission_id)?;
        if self.actor_type == ActorType::Worker {
            let Some(own_worker) = &self.worker_scope else {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    "Crewmate token lacks worker_scope binding.",
                    "Use a properly scoped crewmate token to manage descendant crewmates.",
                ));
            };
            if own_worker == target_worker_id {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    format!(
                        "Crewmate '{}' cannot spin down or kill itself.",
                        own_worker.as_str()
                    ),
                    "Ask your parent crewmate, Captain, or operator to spin you down.",
                ));
            }
            if !target_ancestors.iter().any(|anc| anc == own_worker) {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    format!(
                        "Crewmate '{}' may only spin down or kill its own descendants, not '{}'.",
                        own_worker.as_str(),
                        target_worker_id.as_str()
                    ),
                    "Only an ancestor parent crewmate, the mission Captain, or the operator may stop this crewmate.",
                ));
            }
        }
        Ok(())
    }
}
