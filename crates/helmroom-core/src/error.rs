use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ErrorCode {
    #[serde(rename = "E_UNAUTHORIZED")]
    Unauthorized,
    #[serde(rename = "E_FORBIDDEN")]
    Forbidden,
    #[serde(rename = "E_NOT_FOUND")]
    NotFound,
    #[serde(rename = "E_CONFLICT")]
    Conflict,
    #[serde(rename = "E_INVALID_INPUT")]
    InvalidInput,
    #[serde(rename = "E_INVALID_TRANSITION")]
    InvalidTransition,
    #[serde(rename = "E_PROVIDER_UNAVAILABLE")]
    ProviderUnavailable,
    #[serde(rename = "E_WORKTREE_ESCAPE")]
    WorktreeEscape,
    #[serde(rename = "E_MESSAGE_LOOP_BLOCKED")]
    MessageLoopBlocked,
    #[serde(rename = "E_PROTOCOL_MISMATCH")]
    ProtocolMismatch,
    #[serde(rename = "E_RATE_LIMITED")]
    RateLimited,
    #[serde(rename = "E_OVERLOADED")]
    Overloaded,
    #[serde(rename = "E_FEEDBACK_DISABLED")]
    FeedbackDisabled,
    #[serde(rename = "E_TRANSPORT_INSECURE")]
    TransportInsecure,
    #[serde(rename = "E_INTERNAL")]
    Internal,
}

impl ErrorCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unauthorized => "E_UNAUTHORIZED",
            Self::Forbidden => "E_FORBIDDEN",
            Self::NotFound => "E_NOT_FOUND",
            Self::Conflict => "E_CONFLICT",
            Self::InvalidInput => "E_INVALID_INPUT",
            Self::InvalidTransition => "E_INVALID_TRANSITION",
            Self::ProviderUnavailable => "E_PROVIDER_UNAVAILABLE",
            Self::WorktreeEscape => "E_WORKTREE_ESCAPE",
            Self::MessageLoopBlocked => "E_MESSAGE_LOOP_BLOCKED",
            Self::ProtocolMismatch => "E_PROTOCOL_MISMATCH",
            Self::RateLimited => "E_RATE_LIMITED",
            Self::Overloaded => "E_OVERLOADED",
            Self::FeedbackDisabled => "E_FEEDBACK_DISABLED",
            Self::TransportInsecure => "E_TRANSPORT_INSECURE",
            Self::Internal => "E_INTERNAL",
        }
    }

    #[must_use]
    pub const fn http_status(self) -> u16 {
        match self {
            Self::Unauthorized => 401,
            Self::Forbidden | Self::FeedbackDisabled => 403,
            Self::NotFound => 404,
            Self::Conflict | Self::InvalidTransition | Self::MessageLoopBlocked => 409,
            Self::InvalidInput
            | Self::WorktreeEscape
            | Self::ProtocolMismatch
            | Self::TransportInsecure => 400,
            Self::ProviderUnavailable => 422,
            Self::RateLimited => 429,
            Self::Overloaded => 503,
            Self::Internal => 500,
        }
    }

    #[must_use]
    pub const fn cli_exit_code(self) -> u8 {
        match self {
            Self::InvalidInput
            | Self::WorktreeEscape
            | Self::ProtocolMismatch
            | Self::TransportInsecure => 2,
            Self::Unauthorized | Self::Forbidden | Self::FeedbackDisabled => 3,
            Self::NotFound => 4,
            Self::Conflict
            | Self::InvalidTransition
            | Self::MessageLoopBlocked
            | Self::RateLimited
            | Self::Overloaded => 5,
            Self::ProviderUnavailable | Self::Internal => 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorDetail {
    pub code: ErrorCode,
    pub message: String,
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub error: ErrorDetail,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("[{}] {message}", code.as_str())]
pub struct CaptainError {
    pub code: ErrorCode,
    pub message: String,
    pub hint: String,
}

impl CaptainError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: hint.into(),
        }
    }

    #[must_use]
    pub fn envelope(&self) -> ErrorEnvelope {
        ErrorEnvelope {
            error: ErrorDetail {
                code: self.code,
                message: self.message.clone(),
                hint: self.hint.clone(),
            },
        }
    }

    #[must_use]
    pub fn into_envelope(self) -> ErrorEnvelope {
        ErrorEnvelope {
            error: ErrorDetail {
                code: self.code,
                message: self.message,
                hint: self.hint,
            },
        }
    }

    #[must_use]
    pub fn feedback_disabled() -> Self {
        Self::new(
            ErrorCode::FeedbackDisabled,
            "Feedback reporting is disabled by default.",
            "Ask a human to run `helmroom feedback enable` or inspect a draft with `helmroom feedback send \"...\" --dry-run`.",
        )
    }
}
