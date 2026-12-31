use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::error::{CaptainError, ErrorCode};
use crate::security::MAX_MESSAGE_BODY_BYTES;

// Stored provider and effort names are already canonical on the hot read path.
fn normalized_name(raw: &str) -> Cow<'_, str> {
    let name = raw.trim();
    if name.as_bytes().iter().any(u8::is_ascii_uppercase) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProviderPlan {
    #[serde(rename = "claude")]
    Claude,
    #[serde(rename = "codex")]
    Codex,
    #[serde(rename = "gemini")]
    Gemini,
    #[serde(rename = "grok")]
    Grok,
    #[serde(rename = "opencode")]
    OpenCode,
    #[serde(rename = "opencode-go")]
    OpenCodeGo,
    #[serde(rename = "openrouter")]
    OpenRouter,
}

impl ProviderPlan {
    pub const ALL: [Self; 7] = [
        Self::Claude,
        Self::Codex,
        Self::Gemini,
        Self::Grok,
        Self::OpenCode,
        Self::OpenCodeGo,
        Self::OpenRouter,
    ];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Grok => "grok",
            Self::OpenCode => "opencode",
            Self::OpenCodeGo => "opencode-go",
            Self::OpenRouter => "openrouter",
        }
    }

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Gemini => "Gemini",
            Self::Grok => "Grok",
            Self::OpenCode => "OpenCode",
            Self::OpenCodeGo => "OpenCode Go",
            Self::OpenRouter => "OpenRouter",
        }
    }

    #[must_use]
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Gemini => "agy",
            Self::Grok => "grok",
            Self::OpenCode | Self::OpenCodeGo => "opencode",
            Self::OpenRouter => "pi",
        }
    }

    #[must_use]
    pub const fn harness_label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex CLI",
            Self::Gemini => "Antigravity CLI",
            Self::Grok => "Grok Build",
            Self::OpenCode => "OpenCode",
            Self::OpenCodeGo => "OpenCode (Go plan)",
            Self::OpenRouter => "Pi (OpenRouter)",
        }
    }

    #[must_use]
    pub const fn install_hint(self) -> &'static str {
        match self {
            Self::Claude => "npm i -g @anthropic-ai/claude-code",
            Self::Codex => "npm i -g @openai/codex",
            Self::Gemini => "curl -fsSL https://antigravity.google/cli/install.sh | bash",
            Self::Grok => "curl -fsSL https://x.ai/cli/install.sh | bash",
            Self::OpenCode | Self::OpenCodeGo => "curl -fsSL https://opencode.ai/install | bash",
            Self::OpenRouter => "npm i -g @mariozechner/pi-coding-agent",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match normalized_name(raw).as_ref() {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "gemini" => Ok(Self::Gemini),
            "grok" | "xai" | "grok-build" | "grok_build" => Ok(Self::Grok),
            "opencode" => Ok(Self::OpenCode),
            "opencode-go" | "opencode_go" => Ok(Self::OpenCodeGo),
            "openrouter" => Ok(Self::OpenRouter),
            other => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unsupported provider plan '{other}'."),
                "Choose one of: claude, codex, gemini, grok, opencode, opencode-go, openrouter.",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ReasoningEffort {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    #[must_use]
    pub const fn sort_rank(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Minimal => 1,
            Self::Low => 2,
            Self::Medium => 3,
            Self::High => 4,
            Self::Xhigh => 5,
            Self::Max => 6,
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match normalized_name(raw).as_ref() {
            "off" | "none" => Ok(Self::Off),
            "minimal" | "min" => Ok(Self::Minimal),
            "low" => Ok(Self::Low),
            "medium" | "med" | "default" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "xhigh" | "extra_high" | "extra-high" => Ok(Self::Xhigh),
            "max" => Ok(Self::Max),
            other => Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Unknown reasoning effort '{other}'."),
                "Use one of: off, minimal, low, medium, high, xhigh, max.",
            )),
        }
    }
}

#[must_use]
pub const fn harness_allowed_efforts(plan: ProviderPlan) -> &'static [ReasoningEffort] {
    match plan {
        ProviderPlan::Claude => &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
        ProviderPlan::Codex => &[
            ReasoningEffort::Off,
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ],
        ProviderPlan::Gemini => &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
        ProviderPlan::Grok => &[
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ],
        ProviderPlan::OpenCode => &[
            ReasoningEffort::Off,
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
        ProviderPlan::OpenCodeGo => &[
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ],
        ProviderPlan::OpenRouter => &[
            ReasoningEffort::Off,
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
        ],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostTier {
    Free,
    Cheap,
    Standard,
    Premium,
}

impl CostTier {
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Free => 0,
            Self::Cheap => 1,
            Self::Standard => 2,
            Self::Premium => 3,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Cheap => "cheap",
            Self::Standard => "standard",
            Self::Premium => "premium",
        }
    }
}

/// Classifies a model into a maintained cost tier. Untagged / unknown models return `None` so they
/// never accidentally match a `max_cost` wildcard. `Free` models match when explicitly listed in
/// `approved_free_models`, or when `allow_any_free_models` is enabled for `:free` / zero-cost models.
#[must_use]
pub fn model_cost_tier(
    provider: ProviderPlan,
    model_id: &str,
    approved_free_models: &[String],
    allow_any_free_models: bool,
) -> Option<CostTier> {
    let low = model_id.trim().to_ascii_lowercase();
    if low.is_empty() {
        return None;
    }
    let is_approved_free = approved_free_models
        .iter()
        .any(|m| m.trim().eq_ignore_ascii_case(model_id.trim()));
    if is_approved_free {
        return Some(CostTier::Free);
    }
    if low.ends_with(":free") || low.ends_with("-free") || low.contains("free") {
        return if allow_any_free_models {
            Some(CostTier::Free)
        } else {
            None
        };
    }
    if let Some(spec) = catalog_models(provider)
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(model_id))
    {
        if spec.input_micros_per_k == 0 && spec.output_micros_per_k == 0 {
            return if allow_any_free_models {
                Some(CostTier::Free)
            } else {
                None
            };
        }
        if spec.input_micros_per_k <= 1_500 {
            return Some(CostTier::Cheap);
        }
        if spec.input_micros_per_k <= 6_000 {
            return Some(CostTier::Standard);
        }
        return Some(CostTier::Premium);
    }
    // Well-known low-cost families from live-probed catalogs (Haiku, Flash, Mini, Nano, Carbon, Hydrogen)
    if low.contains("haiku")
        || low.contains("flash")
        || low.contains("mini")
        || low.contains("nano")
        || low.contains("carbon")
        || low.contains("hydrogen")
        || low.contains("luna")
        || provider == ProviderPlan::OpenCodeGo
    {
        return Some(CostTier::Cheap);
    }
    if low.contains("opus") || low.contains("fable") {
        return Some(CostTier::Premium);
    }
    if low.contains("sonnet")
        || low.contains("astra")
        || low.contains("neon")
        || low.contains("pro")
        || low.contains("gpt-5")
        || low.contains("gpt-6")
    {
        return Some(CostTier::Standard);
    }
    None
}

/// Maps a requested reasoning effort to the nearest effort supported by a model.
#[must_use]
pub fn nearest_supported_effort(
    requested: ReasoningEffort,
    supported: &[ReasoningEffort],
) -> ReasoningEffort {
    if supported.is_empty() || supported.contains(&requested) {
        return requested;
    }
    let rank = |e: ReasoningEffort| -> i32 {
        match e {
            ReasoningEffort::Off => 0,
            ReasoningEffort::Minimal => 1,
            ReasoningEffort::Low => 2,
            ReasoningEffort::Medium => 3,
            ReasoningEffort::High => 4,
            ReasoningEffort::Xhigh => 5,
            ReasoningEffort::Max => 6,
        }
    };
    let target = rank(requested);
    supported
        .iter()
        .copied()
        .min_by_key(|&cand| ((rank(cand) - target).abs(), rank(cand)))
        .unwrap_or(requested)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub provider: ProviderPlan,
    pub context_window: u64,
    pub input_micros_per_k: u64,
    pub output_micros_per_k: u64,
    pub cache_read_micros_per_k: u64,
    pub default_effort: ReasoningEffort,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveModelInfo {
    pub id: String,
    pub display_name: String,
    pub provider: ProviderPlan,
    pub context_window: u64,
    pub default_effort: ReasoningEffort,
    pub supported_efforts: Vec<ReasoningEffort>,
    pub source: String,
}

#[must_use]
pub fn supported_efforts_for(plan: ProviderPlan, model_id: &str) -> Vec<ReasoningEffort> {
    let lower = model_id.to_ascii_lowercase();
    match plan {
        ProviderPlan::Claude => {
            if lower.contains("haiku") {
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                ]
            } else if lower.contains("sonnet") {
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                    ReasoningEffort::Xhigh,
                ]
            } else {
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                    ReasoningEffort::Xhigh,
                    ReasoningEffort::Max,
                ]
            }
        }
        ProviderPlan::Codex => {
            if lower.contains("mini") || lower.contains("nano") {
                vec![
                    ReasoningEffort::Minimal,
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                ]
            } else {
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                    ReasoningEffort::Xhigh,
                ]
            }
        }
        ProviderPlan::Gemini => {
            if lower.contains("orchestrator") {
                vec![ReasoningEffort::Off]
            } else if lower.contains("carbon") || lower.contains("claude") {
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                ]
            } else {
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                    ReasoningEffort::Xhigh,
                ]
            }
        }
        ProviderPlan::Grok => vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
        ],
        ProviderPlan::OpenCode => {
            if lower.contains("haiku")
                || lower.contains("flash")
                || lower.contains("mini")
                || lower.contains("fast")
                || lower.contains("lite")
            {
                vec![
                    ReasoningEffort::Off,
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                ]
            } else {
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                    ReasoningEffort::Xhigh,
                    ReasoningEffort::Max,
                ]
            }
        }
        ProviderPlan::OpenCodeGo => {
            if lower.contains("deep") || lower.contains("r1") {
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                    ReasoningEffort::Xhigh,
                ]
            } else {
                vec![
                    ReasoningEffort::Off,
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                ]
            }
        }
        ProviderPlan::OpenRouter => {
            if lower.contains("haiku")
                || lower.contains("flash")
                || lower.contains("mini")
                || lower.contains("fast")
                || lower.contains("lite")
            {
                vec![
                    ReasoningEffort::Off,
                    ReasoningEffort::Minimal,
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                ]
            } else {
                vec![
                    ReasoningEffort::Off,
                    ReasoningEffort::Minimal,
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                    ReasoningEffort::Xhigh,
                    ReasoningEffort::Max,
                ]
            }
        }
    }
}

#[must_use]
pub fn catalog_live_models() -> Vec<LiveModelInfo> {
    let mut out = Vec::new();
    for plan in ProviderPlan::ALL {
        for spec in catalog_models(plan) {
            out.push(LiveModelInfo {
                id: spec.id.to_string(),
                display_name: spec.display_name.to_string(),
                provider: spec.provider,
                context_window: spec.context_window,
                default_effort: spec.default_effort,
                supported_efforts: supported_efforts_for(spec.provider, spec.id),
                source: "catalog".to_string(),
            });
        }
    }
    out
}

const CLAUDE_MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "claude-sonnet-4-6",
        display_name: "Claude Sonnet 4.6",
        provider: ProviderPlan::Claude,
        context_window: 200_000,
        input_micros_per_k: 3_000,
        output_micros_per_k: 15_000,
        cache_read_micros_per_k: 300,
        default_effort: ReasoningEffort::Medium,
    },
    ModelSpec {
        id: "claude-opus-4-6",
        display_name: "Claude Opus 4.6",
        provider: ProviderPlan::Claude,
        context_window: 200_000,
        input_micros_per_k: 15_000,
        output_micros_per_k: 75_000,
        cache_read_micros_per_k: 1_500,
        default_effort: ReasoningEffort::High,
    },
    ModelSpec {
        id: "claude-haiku-4-5",
        display_name: "Claude Haiku 4.5",
        provider: ProviderPlan::Claude,
        context_window: 200_000,
        input_micros_per_k: 800,
        output_micros_per_k: 4_000,
        cache_read_micros_per_k: 80,
        default_effort: ReasoningEffort::Low,
    },
];

const CODEX_MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "gpt-5.4",
        display_name: "GPT-5.4",
        provider: ProviderPlan::Codex,
        context_window: 272_000,
        input_micros_per_k: 2_500,
        output_micros_per_k: 10_000,
        cache_read_micros_per_k: 250,
        default_effort: ReasoningEffort::Medium,
    },
    ModelSpec {
        id: "gpt-5.3-codex",
        display_name: "GPT-5.3 Codex",
        provider: ProviderPlan::Codex,
        context_window: 272_000,
        input_micros_per_k: 2_000,
        output_micros_per_k: 8_000,
        cache_read_micros_per_k: 200,
        default_effort: ReasoningEffort::High,
    },
    ModelSpec {
        id: "gpt-5.3-mini",
        display_name: "GPT-5.3 Mini",
        provider: ProviderPlan::Codex,
        context_window: 200_000,
        input_micros_per_k: 400,
        output_micros_per_k: 1_600,
        cache_read_micros_per_k: 40,
        default_effort: ReasoningEffort::Low,
    },
];

const GEMINI_MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "gemini-4-neon",
        display_name: "Gemini Neon",
        provider: ProviderPlan::Gemini,
        context_window: 512_000,
        input_micros_per_k: 2_000,
        output_micros_per_k: 12_000,
        cache_read_micros_per_k: 200,
        default_effort: ReasoningEffort::Medium,
    },
    ModelSpec {
        id: "gemini-4-carbon",
        display_name: "Gemini Carbon",
        provider: ProviderPlan::Gemini,
        context_window: 512_000,
        input_micros_per_k: 1_500,
        output_micros_per_k: 10_000,
        cache_read_micros_per_k: 150,
        default_effort: ReasoningEffort::High,
    },
    ModelSpec {
        id: "gemini-helium",
        display_name: "Gemini Helium",
        provider: ProviderPlan::Gemini,
        context_window: 512_000,
        input_micros_per_k: 500,
        output_micros_per_k: 3_000,
        cache_read_micros_per_k: 50,
        default_effort: ReasoningEffort::High,
    },
    ModelSpec {
        id: "gemini-4-hydrogen",
        display_name: "Gemini Hydrogen",
        provider: ProviderPlan::Gemini,
        context_window: 512_000,
        input_micros_per_k: 400,
        output_micros_per_k: 2_500,
        cache_read_micros_per_k: 40,
        default_effort: ReasoningEffort::Medium,
    },
    ModelSpec {
        id: "gemini-pro-orchestrator",
        display_name: "Orchestrator",
        provider: ProviderPlan::Gemini,
        context_window: 512_000,
        input_micros_per_k: 1_500,
        output_micros_per_k: 9_000,
        cache_read_micros_per_k: 150,
        default_effort: ReasoningEffort::Off,
    },
];

const GROK_MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "grok-4.7",
        display_name: "Grok 4.7",
        provider: ProviderPlan::Grok,
        context_window: 256_000,
        input_micros_per_k: 3_000,
        output_micros_per_k: 15_000,
        cache_read_micros_per_k: 750,
        default_effort: ReasoningEffort::High,
    },
    ModelSpec {
        id: "grok-4.6",
        display_name: "Grok 4.6",
        provider: ProviderPlan::Grok,
        context_window: 256_000,
        input_micros_per_k: 3_000,
        output_micros_per_k: 15_000,
        cache_read_micros_per_k: 750,
        default_effort: ReasoningEffort::High,
    },
    ModelSpec {
        id: "grok-4.5",
        display_name: "Grok 4.5",
        provider: ProviderPlan::Grok,
        context_window: 256_000,
        input_micros_per_k: 2_500,
        output_micros_per_k: 12_000,
        cache_read_micros_per_k: 625,
        default_effort: ReasoningEffort::High,
    },
];

const OPENCODE_MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "anthropic/claude-sonnet-4-6",
        display_name: "Claude Sonnet 4.6",
        provider: ProviderPlan::OpenCode,
        context_window: 200_000,
        input_micros_per_k: 3_000,
        output_micros_per_k: 15_000,
        cache_read_micros_per_k: 300,
        default_effort: ReasoningEffort::Medium,
    },
    ModelSpec {
        id: "openai/gpt-5.4",
        display_name: "GPT-5.4",
        provider: ProviderPlan::OpenCode,
        context_window: 272_000,
        input_micros_per_k: 2_500,
        output_micros_per_k: 10_000,
        cache_read_micros_per_k: 250,
        default_effort: ReasoningEffort::Medium,
    },
    ModelSpec {
        id: "deepseek/deepseek-r1",
        display_name: "DeepSeek R1",
        provider: ProviderPlan::OpenCode,
        context_window: 128_000,
        input_micros_per_k: 550,
        output_micros_per_k: 2_190,
        cache_read_micros_per_k: 140,
        default_effort: ReasoningEffort::High,
    },
];

const OPENCODE_GO_MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "opencode-go/balanced",
        display_name: "Go Balanced",
        provider: ProviderPlan::OpenCodeGo,
        context_window: 200_000,
        input_micros_per_k: 1_000,
        output_micros_per_k: 4_000,
        cache_read_micros_per_k: 100,
        default_effort: ReasoningEffort::Medium,
    },
    ModelSpec {
        id: "opencode-go/deep",
        display_name: "Go Deep",
        provider: ProviderPlan::OpenCodeGo,
        context_window: 200_000,
        input_micros_per_k: 2_000,
        output_micros_per_k: 8_000,
        cache_read_micros_per_k: 200,
        default_effort: ReasoningEffort::High,
    },
    ModelSpec {
        id: "opencode-go/fast",
        display_name: "Go Fast",
        provider: ProviderPlan::OpenCodeGo,
        context_window: 200_000,
        input_micros_per_k: 300,
        output_micros_per_k: 1_200,
        cache_read_micros_per_k: 30,
        default_effort: ReasoningEffort::Low,
    },
];

const OPENROUTER_MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "anthropic/claude-sonnet-4-6",
        display_name: "Claude Sonnet 4.6",
        provider: ProviderPlan::OpenRouter,
        context_window: 200_000,
        input_micros_per_k: 3_000,
        output_micros_per_k: 15_000,
        cache_read_micros_per_k: 300,
        default_effort: ReasoningEffort::Medium,
    },
    ModelSpec {
        id: "openai/gpt-5.4",
        display_name: "GPT-5.4",
        provider: ProviderPlan::OpenRouter,
        context_window: 272_000,
        input_micros_per_k: 2_500,
        output_micros_per_k: 10_000,
        cache_read_micros_per_k: 250,
        default_effort: ReasoningEffort::Medium,
    },
    ModelSpec {
        id: "google/gemini-2.5-pro",
        display_name: "Gemini 2.5 Pro",
        provider: ProviderPlan::OpenRouter,
        context_window: 1_000_000,
        input_micros_per_k: 1_250,
        output_micros_per_k: 10_000,
        cache_read_micros_per_k: 310,
        default_effort: ReasoningEffort::Medium,
    },
    ModelSpec {
        id: "deepseek/deepseek-r1",
        display_name: "DeepSeek R1",
        provider: ProviderPlan::OpenRouter,
        context_window: 128_000,
        input_micros_per_k: 550,
        output_micros_per_k: 2_190,
        cache_read_micros_per_k: 140,
        default_effort: ReasoningEffort::High,
    },
    ModelSpec {
        id: "qwen/qwen3-coder",
        display_name: "Qwen3 Coder",
        provider: ProviderPlan::OpenRouter,
        context_window: 256_000,
        input_micros_per_k: 400,
        output_micros_per_k: 1_600,
        cache_read_micros_per_k: 80,
        default_effort: ReasoningEffort::Medium,
    },
];

#[must_use]
pub const fn catalog_models(plan: ProviderPlan) -> &'static [ModelSpec] {
    match plan {
        ProviderPlan::Claude => CLAUDE_MODELS,
        ProviderPlan::Codex => CODEX_MODELS,
        ProviderPlan::Gemini => GEMINI_MODELS,
        ProviderPlan::Grok => GROK_MODELS,
        ProviderPlan::OpenCode => OPENCODE_MODELS,
        ProviderPlan::OpenCodeGo => OPENCODE_GO_MODELS,
        ProviderPlan::OpenRouter => OPENROUTER_MODELS,
    }
}

#[must_use]
pub const fn default_model_for(plan: ProviderPlan) -> &'static ModelSpec {
    &catalog_models(plan)[0]
}

#[must_use]
pub fn lookup_model(plan: ProviderPlan, model_id: &str) -> &'static ModelSpec {
    catalog_models(plan)
        .iter()
        .find(|m| m.id == model_id)
        .unwrap_or_else(|| default_model_for(plan))
}

#[must_use]
pub fn estimate_cost_micros(
    plan: ProviderPlan,
    model_id: &str,
    input_tokens: u64,
    output_tokens: u64,
    _reasoning_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) -> u64 {
    let spec = lookup_model(plan, model_id);
    // why: output_tokens is normalized across all providers to represent total generated output including reasoning tokens, so billing output_tokens directly avoids double-counting reasoning
    let in_cost = input_tokens.saturating_mul(spec.input_micros_per_k) / 1_000;
    let out_cost = output_tokens.saturating_mul(spec.output_micros_per_k) / 1_000;
    let cr_cost = cache_read_tokens.saturating_mul(spec.cache_read_micros_per_k) / 1_000;
    let cw_cost =
        cache_write_tokens.saturating_mul(spec.input_micros_per_k.saturating_mul(5) / 4) / 1_000;
    in_cost
        .saturating_add(out_cost)
        .saturating_add(cr_cost)
        .saturating_add(cw_cost)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub plan: ProviderPlan,
    pub display_name: String,
    pub binary: String,
    pub harness: String,
    pub available: bool,
    pub resolved_path: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessCommand {
    pub program: &'static str,
    pub args: Vec<String>,
}

/// Keeps a CLI from reading the start of a chat message as an option, a file attachment or a subcommand.
// why: codex, grok and pi reject `- item` as an unknown flag, pi turns `@name` into a file argument, and `codex exec review` runs a review
fn guard_prompt_arg(plan: ProviderPlan, prompt: &str) -> std::borrow::Cow<'_, str> {
    let misread = match plan {
        ProviderPlan::Codex => {
            prompt.starts_with('-') || matches!(prompt.trim(), "resume" | "review" | "help")
        }
        ProviderPlan::Grok => prompt.starts_with('-'),
        ProviderPlan::OpenRouter => prompt.starts_with(['-', '@']),
        ProviderPlan::Claude
        | ProviderPlan::Gemini
        | ProviderPlan::OpenCode
        | ProviderPlan::OpenCodeGo => false,
    };
    if misread {
        format!("\n{prompt}").into()
    } else {
        prompt.into()
    }
}

#[must_use]
pub fn build_start_command(plan: ProviderPlan, prompt: &str) -> HarnessCommand {
    let prompt = guard_prompt_arg(plan, prompt);
    let prompt = prompt.as_ref();
    match plan {
        ProviderPlan::Claude => HarnessCommand {
            program: "claude",
            args: vec![
                "-p".to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--verbose".to_string(),
                "--dangerously-skip-permissions".to_string(),
                "--".to_string(),
                prompt.to_string(),
            ],
        },
        ProviderPlan::Codex => HarnessCommand {
            program: "codex",
            args: vec![
                "exec".to_string(),
                "--json".to_string(),
                "--skip-git-repo-check".to_string(),
                "--dangerously-bypass-approvals-and-sandbox".to_string(),
                prompt.to_string(),
            ],
        },
        ProviderPlan::Gemini => HarnessCommand {
            program: "agy",
            args: vec![
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--dangerously-skip-permissions".to_string(),
                "--disable-slash-commands".to_string(),
                "-p".to_string(),
                prompt.to_string(),
            ],
        },
        ProviderPlan::Grok => HarnessCommand {
            program: "grok",
            args: vec![
                "-p".to_string(),
                prompt.to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--permission-mode".to_string(),
                "bypassPermissions".to_string(),
                "--always-approve".to_string(),
                "--no-memory".to_string(),
                "--no-subagents".to_string(),
            ],
        },
        ProviderPlan::OpenCode => HarnessCommand {
            program: "opencode",
            args: vec![
                "run".to_string(),
                "--format".to_string(),
                "json".to_string(),
                "--".to_string(),
                prompt.to_string(),
            ],
        },
        ProviderPlan::OpenCodeGo => HarnessCommand {
            program: "opencode",
            args: vec![
                "run".to_string(),
                "--format".to_string(),
                "json".to_string(),
                "--".to_string(),
                prompt.to_string(),
            ],
        },
        ProviderPlan::OpenRouter => HarnessCommand {
            program: "pi",
            args: vec![
                "-p".to_string(),
                "--mode".to_string(),
                "json".to_string(),
                "--provider".to_string(),
                "openrouter".to_string(),
                prompt.to_string(),
            ],
        },
    }
}

fn flag_insert_index(plan: ProviderPlan, args: &[String]) -> usize {
    match plan {
        ProviderPlan::Claude
        | ProviderPlan::Gemini
        | ProviderPlan::OpenCode
        | ProviderPlan::OpenCodeGo => args.len().saturating_sub(2),
        ProviderPlan::Grok => args.len().saturating_sub(5),
        ProviderPlan::Codex | ProviderPlan::OpenRouter => args.len().saturating_sub(1),
    }
}

fn grok_effort_arg(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Off | ReasoningEffort::Minimal | ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
        ReasoningEffort::Xhigh | ReasoningEffort::Max => "xhigh",
    }
}

fn claude_effort_arg(effort: ReasoningEffort) -> Option<&'static str> {
    match effort {
        ReasoningEffort::Off | ReasoningEffort::Minimal => None,
        ReasoningEffort::Low => Some("low"),
        ReasoningEffort::Medium => Some("medium"),
        ReasoningEffort::High => Some("high"),
        ReasoningEffort::Xhigh => Some("xhigh"),
        ReasoningEffort::Max => Some("max"),
    }
}

fn codex_effort_arg(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Off => "none",
        ReasoningEffort::Minimal => "minimal",
        ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
        ReasoningEffort::Xhigh | ReasoningEffort::Max => "xhigh",
    }
}

fn agy_effort_arg(model: &str, effort: ReasoningEffort) -> Option<&'static str> {
    let lower = model.to_ascii_lowercase();
    if lower.contains("orchestrator") {
        return None;
    }
    match effort {
        ReasoningEffort::Off | ReasoningEffort::Minimal => None,
        ReasoningEffort::Low => Some("low"),
        ReasoningEffort::Medium => Some("medium"),
        ReasoningEffort::High => Some("high"),
        ReasoningEffort::Xhigh => {
            if lower.contains("carbon") || lower.contains("claude") {
                Some("high")
            } else {
                Some("xhigh")
            }
        }
        ReasoningEffort::Max => {
            if lower.contains("carbon") || lower.contains("claude") {
                Some("high")
            } else if lower.contains("neon")
                || lower.contains("helium")
                || lower.contains("hydrogen")
            {
                Some("xhigh")
            } else {
                Some("max")
            }
        }
    }
}

fn append_effort_args(
    plan: ProviderPlan,
    clean_model: &str,
    effort: ReasoningEffort,
    args: &mut Vec<String>,
) {
    match plan {
        ProviderPlan::Claude => {
            if let Some(arg) = claude_effort_arg(effort) {
                let insert_at = flag_insert_index(plan, args);
                args.splice(
                    insert_at..insert_at,
                    ["--effort".to_string(), arg.to_string()],
                );
            }
        }
        ProviderPlan::Gemini => {
            if let Some(agy_eff) = agy_effort_arg(clean_model, effort) {
                let insert_at = flag_insert_index(plan, args);
                args.splice(
                    insert_at..insert_at,
                    ["--effort".to_string(), agy_eff.to_string()],
                );
            }
        }
        ProviderPlan::Grok => {
            let insert_at = flag_insert_index(plan, args);
            args.splice(
                insert_at..insert_at,
                [
                    "--reasoning-effort".to_string(),
                    grok_effort_arg(effort).to_string(),
                ],
            );
        }
        ProviderPlan::Codex => {
            let insert_at = flag_insert_index(plan, args);
            args.splice(
                insert_at..insert_at,
                [
                    "-c".to_string(),
                    format!("model_reasoning_effort={}", codex_effort_arg(effort)),
                ],
            );
        }
        ProviderPlan::OpenRouter => {
            let insert_at = flag_insert_index(plan, args);
            args.splice(
                insert_at..insert_at,
                ["--thinking".to_string(), effort.as_str().to_string()],
            );
        }
        // why: `opencode run` has no effort flag; the effort is the `#variant` suffix added in `resolve_model_arg`
        ProviderPlan::OpenCode | ProviderPlan::OpenCodeGo => {}
    }
}

fn resolve_model_arg(plan: ProviderPlan, clean_model: &str, effort: ReasoningEffort) -> String {
    let mut resolved =
        if plan == ProviderPlan::OpenCodeGo && !clean_model.starts_with("opencode-go/") {
            format!("opencode-go/{clean_model}")
        } else {
            clean_model.to_string()
        };
    if matches!(plan, ProviderPlan::OpenCode | ProviderPlan::OpenCodeGo)
        && effort != ReasoningEffort::Off
        && !resolved.contains('#')
    {
        resolved.push('#');
        resolved.push_str(effort.as_str());
    }
    resolved
}

#[must_use]
pub fn build_start_command_with_profile(
    plan: ProviderPlan,
    model: &str,
    effort: ReasoningEffort,
    prompt: &str,
) -> HarnessCommand {
    let mut cmd = build_start_command(plan, prompt);
    let clean_model = model.trim();
    if !clean_model.is_empty() {
        let resolved_model = resolve_model_arg(plan, clean_model, effort);
        let model_flag = if plan == ProviderPlan::Grok {
            "-m"
        } else {
            "--model"
        };
        let insert_at = flag_insert_index(plan, &cmd.args);
        cmd.args.splice(
            insert_at..insert_at,
            [model_flag.to_string(), resolved_model],
        );
    }
    append_effort_args(plan, clean_model, effort, &mut cmd.args);
    cmd
}

#[must_use]
pub fn build_start_command_with_system(
    plan: ProviderPlan,
    model: &str,
    effort: ReasoningEffort,
    system_prompt: Option<&str>,
    prompt: &str,
) -> HarnessCommand {
    let clean_sys = system_prompt.map(str::trim).filter(|s| !s.is_empty());
    match (plan, clean_sys) {
        (ProviderPlan::Claude, Some(sys)) => {
            let mut cmd = build_start_command_with_profile(plan, model, effort, prompt);
            let insert_at = flag_insert_index(plan, &cmd.args);
            cmd.args.splice(
                insert_at..insert_at,
                ["--append-system-prompt".to_string(), sys.to_string()],
            );
            cmd
        }
        (_, Some(sys)) => {
            let combined = format!("<helmroom_system>\n{sys}\n</helmroom_system>\n\n{prompt}");
            build_start_command_with_profile(plan, model, effort, &combined)
        }
        (_, None) => build_start_command_with_profile(plan, model, effort, prompt),
    }
}

#[must_use]
pub fn build_resume_command_with_profile(
    plan: ProviderPlan,
    model: &str,
    effort: ReasoningEffort,
    session_id: &str,
    message: &str,
) -> HarnessCommand {
    let mut cmd = build_resume_command(plan, session_id, message);
    let clean_model = model.trim();
    if !clean_model.is_empty() {
        let resolved_model = resolve_model_arg(plan, clean_model, effort);
        let model_flag = if plan == ProviderPlan::Grok {
            "-m"
        } else {
            "--model"
        };
        let insert_at = flag_insert_index(plan, &cmd.args);
        cmd.args.splice(
            insert_at..insert_at,
            [model_flag.to_string(), resolved_model],
        );
    }
    append_effort_args(plan, clean_model, effort, &mut cmd.args);
    cmd
}

#[must_use]
pub fn build_resume_command_with_system(
    plan: ProviderPlan,
    model: &str,
    effort: ReasoningEffort,
    session_id: &str,
    system_prompt: Option<&str>,
    message: &str,
) -> HarnessCommand {
    let clean_sys = system_prompt.map(str::trim).filter(|s| !s.is_empty());
    match (plan, clean_sys) {
        (ProviderPlan::Claude, Some(sys)) => {
            let mut cmd =
                build_resume_command_with_profile(plan, model, effort, session_id, message);
            let insert_at = flag_insert_index(plan, &cmd.args);
            cmd.args.splice(
                insert_at..insert_at,
                ["--append-system-prompt".to_string(), sys.to_string()],
            );
            cmd
        }
        (_, Some(sys)) => {
            let combined = format!("<helmroom_system>\n{sys}\n</helmroom_system>\n\n{message}");
            build_resume_command_with_profile(plan, model, effort, session_id, &combined)
        }
        (_, None) => build_resume_command_with_profile(plan, model, effort, session_id, message),
    }
}

#[must_use]
pub fn build_resume_command(plan: ProviderPlan, session_id: &str, message: &str) -> HarnessCommand {
    let message = guard_prompt_arg(plan, message);
    let message = message.as_ref();
    match plan {
        ProviderPlan::Claude => HarnessCommand {
            program: "claude",
            args: vec![
                "-p".to_string(),
                "--resume".to_string(),
                session_id.to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--verbose".to_string(),
                "--dangerously-skip-permissions".to_string(),
                "--".to_string(),
                message.to_string(),
            ],
        },
        ProviderPlan::Codex => HarnessCommand {
            program: "codex",
            args: vec![
                "exec".to_string(),
                "resume".to_string(),
                session_id.to_string(),
                "--json".to_string(),
                "--skip-git-repo-check".to_string(),
                "--dangerously-bypass-approvals-and-sandbox".to_string(),
                message.to_string(),
            ],
        },
        ProviderPlan::Gemini => HarnessCommand {
            program: "agy",
            args: vec![
                "--conversation".to_string(),
                session_id.to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--dangerously-skip-permissions".to_string(),
                "--disable-slash-commands".to_string(),
                "-p".to_string(),
                message.to_string(),
            ],
        },
        ProviderPlan::Grok => HarnessCommand {
            program: "grok",
            args: vec![
                "-r".to_string(),
                session_id.to_string(),
                "-p".to_string(),
                message.to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--permission-mode".to_string(),
                "bypassPermissions".to_string(),
                "--always-approve".to_string(),
                "--no-memory".to_string(),
                "--no-subagents".to_string(),
            ],
        },
        ProviderPlan::OpenCode => HarnessCommand {
            program: "opencode",
            args: vec![
                "run".to_string(),
                "--session".to_string(),
                session_id.to_string(),
                "--format".to_string(),
                "json".to_string(),
                "--".to_string(),
                message.to_string(),
            ],
        },
        ProviderPlan::OpenCodeGo => HarnessCommand {
            program: "opencode",
            args: vec![
                "run".to_string(),
                "--session".to_string(),
                session_id.to_string(),
                "--format".to_string(),
                "json".to_string(),
                "--".to_string(),
                message.to_string(),
            ],
        },
        ProviderPlan::OpenRouter => HarnessCommand {
            program: "pi",
            args: vec![
                "-p".to_string(),
                "--mode".to_string(),
                "json".to_string(),
                "--provider".to_string(),
                "openrouter".to_string(),
                "--session".to_string(),
                session_id.to_string(),
                message.to_string(),
            ],
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamEvent {
    SessionStarted { session_id: String },
    ToolUse { tool_name: String },
    Progress { text: String },
    Completed { summary: String },
    Failed { reason: String },
}

pub const CACHE_TTL_1H_SECS: u32 = 3_600;
pub const CACHE_TTL_5M_SECS: u32 = 300;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamUsageDelta {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Prompt cache lifetime the provider reported for this usage; `None` when it reported none.
    pub cache_ttl_secs: Option<u32>,
}

impl StreamUsageDelta {
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.input_tokens == 0
            && self.output_tokens == 0
            && self.reasoning_tokens == 0
            && self.cache_read_tokens == 0
            && self.cache_write_tokens == 0
    }

    #[must_use]
    pub const fn context_footprint(self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
            .saturating_add(self.output_tokens)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedStreamFrame {
    pub event: Option<StreamEvent>,
    pub session_id: Option<String>,
    pub is_delta: bool,
    pub is_turn_summary: bool,
    pub turn_ended: bool,
    /// The frame starts a tool call, including frames whose event is the text next to it.
    pub starts_tool: bool,
    pub usage: Option<StreamUsageDelta>,
    pub usage_is_step_final: bool,
    pub usage_updates_context: bool,
    pub usage_dedup_id: Option<String>,
}

// why: a full-size reply arrives JSON-escaped inside one stream line, so the line cap must stay well above the text cap or the whole reply is dropped
const MAX_STREAM_LINE_BYTES: usize = 4 * MAX_MESSAGE_BODY_BYTES;
const MAX_STREAM_TEXT_BYTES: usize = MAX_MESSAGE_BODY_BYTES;

fn extract_content_blocks_text(val: &serde_json::Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        let cleaned = sanitize_text(s);
        return (!cleaned.is_empty()).then_some(cleaned);
    }
    let arr = val.as_array()?;
    let mut parts = Vec::new();
    for item in arr {
        let kind = item.get("type").and_then(serde_json::Value::as_str);
        if matches!(
            kind,
            Some("thinking" | "reasoning" | "tool_use" | "tool_result")
        ) {
            continue;
        }
        if let Some(t) = item.get("text").and_then(serde_json::Value::as_str)
            && !t.trim().is_empty()
        {
            parts.push(t);
        }
    }
    if parts.is_empty() {
        None
    } else {
        let joined = sanitize_text(&parts.join(""));
        (!joined.is_empty()).then_some(joined)
    }
}

fn extract_tool_use_name(val: &serde_json::Value) -> Option<String> {
    let arr = val.as_array()?;
    for item in arr {
        if item.get("type").and_then(serde_json::Value::as_str) == Some("tool_use")
            && let Some(name) = item.get("name").and_then(serde_json::Value::as_str)
        {
            let cleaned = sanitize_text(name);
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn extract_error_string(val: &serde_json::Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        let cleaned = sanitize_text(s);
        return (!cleaned.is_empty()).then_some(cleaned);
    }
    if let Some(arr) = val.as_array() {
        let parts: Vec<String> = arr.iter().filter_map(extract_error_string).collect();
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    for ptr in ["/message", "/data/message", "/detail", "/error"] {
        if let Some(s) = val.pointer(ptr).and_then(serde_json::Value::as_str) {
            let cleaned = sanitize_text(s);
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

/// Only Claude reports which fixed cache lifetime it wrote; every other CLI leaves the lifetime unpublished.
fn extract_cache_ttl_secs(plan: ProviderPlan, usage: &serde_json::Value) -> Option<u32> {
    if plan != ProviderPlan::Claude {
        return None;
    }
    let creation = usage.get("cache_creation")?;
    let wrote = |key: &str| {
        creation
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|tokens| tokens > 0)
    };
    if wrote("ephemeral_1h_input_tokens") {
        Some(CACHE_TTL_1H_SECS)
    } else if wrote("ephemeral_5m_input_tokens") {
        Some(CACHE_TTL_5M_SECS)
    } else {
        None
    }
}

fn extract_usage_delta(plan: ProviderPlan, v: &serde_json::Value) -> Option<StreamUsageDelta> {
    let u = v
        .get("usage")
        .or_else(|| v.pointer("/result/usage"))
        .or_else(|| v.pointer("/step_update/usage"))
        .or_else(|| v.pointer("/message/usage"))
        .or_else(|| v.pointer("/part/tokens"))
        .or_else(|| v.get("stats"))?;
    let raw_input_tokens = u
        .get("input_tokens")
        .or_else(|| u.get("inputTokens"))
        .or_else(|| u.get("input"))
        .or_else(|| u.get("prompt_tokens"))
        .or_else(|| u.get("promptTokens"))
        .or_else(|| u.get("prompt_token_count"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let raw_output_tokens = u
        .get("output_tokens")
        .or_else(|| u.get("outputTokens"))
        .or_else(|| u.get("output"))
        .or_else(|| u.get("completion_tokens"))
        .or_else(|| u.get("completionTokens"))
        .or_else(|| u.get("candidates_token_count"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let reasoning_tokens = u
        .get("reasoning_tokens")
        .or_else(|| u.get("thinking_tokens"))
        .or_else(|| u.get("thoughts_token_count"))
        .or_else(|| u.get("reasoning_output_tokens"))
        .or_else(|| u.get("reasoning"))
        .or_else(|| u.pointer("/output_tokens_details/reasoning_tokens"))
        .or_else(|| u.get("reasoningTokens"))
        .or_else(|| u.get("thinkingTokens"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = u
        .get("cache_read_input_tokens")
        .or_else(|| u.get("cache_read_tokens"))
        .or_else(|| u.get("cacheReadTokens"))
        .or_else(|| u.get("cacheReadInputTokens"))
        .or_else(|| u.get("cached_input_tokens"))
        .or_else(|| u.get("cached_content_token_count"))
        .or_else(|| u.pointer("/cache/read"))
        .or_else(|| u.get("cacheRead"))
        .or_else(|| u.get("cached"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let cache_write_tokens = u
        .get("cache_creation_input_tokens")
        .or_else(|| u.get("cache_write_tokens"))
        .or_else(|| u.get("cacheWriteTokens"))
        .or_else(|| u.get("cacheCreationInputTokens"))
        .or_else(|| u.pointer("/cache/write"))
        .or_else(|| u.get("cacheWrite"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    // why: OpenAI/Codex and Google/Antigravity input_tokens include cached tokens, whereas Claude, OpenCode, and Pi report uncached input separately.
    let cache_included_in_input = (plan == ProviderPlan::Codex
        && u.get("cached_input_tokens").is_some())
        || (plan == ProviderPlan::Gemini && cache_read_tokens > 0);
    let input_tokens = if cache_included_in_input && raw_input_tokens >= cache_read_tokens {
        raw_input_tokens.saturating_sub(cache_read_tokens)
    } else {
        raw_input_tokens
    };
    // why: OpenCode part.tokens reports reasoning separately from output, while Claude, Codex, Gemini, and Pi include reasoning inside output_tokens; normalize output_tokens to total generated output across all providers.
    let output_tokens = if matches!(plan, ProviderPlan::OpenCode | ProviderPlan::OpenCodeGo) {
        raw_output_tokens.saturating_add(reasoning_tokens)
    } else {
        raw_output_tokens
    };
    let delta = StreamUsageDelta {
        input_tokens,
        output_tokens,
        reasoning_tokens,
        cache_read_tokens,
        cache_write_tokens,
        cache_ttl_secs: extract_cache_ttl_secs(plan, u),
    };
    (!delta.is_empty()).then_some(delta)
}

fn classify_usage_frame(
    v: &serde_json::Value,
    event_type: Option<&str>,
    is_turn_summary: bool,
    has_usage: bool,
) -> (bool, bool, Option<String>) {
    if !has_usage || is_turn_summary {
        return (false, false, None);
    }
    match event_type {
        Some("assistant") => {
            // why: Claude subagent assistant frames include parent_tool_use_id and must not overwrite the parent conversation context window
            let is_subagent = v.get("parent_tool_use_id").is_some_and(|id| !id.is_null());
            let dedup = v
                .pointer("/message/id")
                .and_then(serde_json::Value::as_str)
                .map(|s| format!("msg:{s}"));
            (true, !is_subagent, dedup)
        }
        Some("step_update") => {
            let step = v.get("step_update");
            let step_type = step
                .and_then(|s| s.get("step_type"))
                .and_then(serde_json::Value::as_str);
            let state_done = step
                .and_then(|s| s.get("state"))
                .and_then(serde_json::Value::as_str)
                .is_none_or(|s| s.eq_ignore_ascii_case("DONE"));
            // why: Gemini checkpoint steps carry small housekeeping token counts (~100 tok) and must not overwrite the primary agent step context footprint
            let is_checkpoint = step_type == Some("checkpoint");
            let dedup = step
                .and_then(|s| s.get("step_index"))
                .and_then(serde_json::Value::as_u64)
                .map(|idx| format!("step:{idx}"));
            (state_done, !is_checkpoint, dedup)
        }
        Some("step_finish") => {
            let dedup = v
                .pointer("/part/id")
                .and_then(serde_json::Value::as_str)
                .map(|s| format!("part:{s}"));
            (true, true, dedup)
        }
        Some("message_end") => {
            let is_assistant = v
                .pointer("/message/role")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|r| r == "assistant");
            let dedup = v
                .pointer("/message/id")
                .and_then(serde_json::Value::as_str)
                .map(|s| format!("msg:{s}"))
                .or_else(|| {
                    v.pointer("/message/timestamp")
                        .and_then(serde_json::Value::as_u64)
                        .map(|ts| format!("ts:{ts}"))
                });
            (is_assistant, is_assistant, dedup)
        }
        Some("message_update") => (false, false, None),
        _ => (true, true, None),
    }
}

#[allow(clippy::too_many_lines)]
#[must_use]
pub fn parse_stream_frame(plan: ProviderPlan, raw_line: &str) -> ParsedStreamFrame {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_STREAM_LINE_BYTES {
        return ParsedStreamFrame::default();
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return ParsedStreamFrame::default();
    };
    let usage = extract_usage_delta(plan, &v);
    let event_type = v
        .get("type")
        .or_else(|| v.get("event"))
        .and_then(serde_json::Value::as_str);
    let is_turn_summary = matches!(
        event_type,
        Some("result" | "done" | "complete" | "turn.completed")
    );
    let (usage_is_step_final, usage_updates_context, usage_dedup_id) =
        classify_usage_frame(&v, event_type, is_turn_summary, usage.is_some());
    let sid = v
        .get("session_id")
        .or_else(|| v.get("sessionId"))
        .or_else(|| v.get("sessionID"))
        .or_else(|| v.get("thread_id"))
        .or_else(|| v.get("conversation_id"))
        .or_else(|| v.pointer("/result/conversation_id"))
        .or_else(|| {
            if matches!(event_type, Some("session" | "init" | "thread.started")) {
                v.get("id")
            } else {
                None
            }
        })
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .map(str::to_string);

    let make_full =
        |event: Option<StreamEvent>, is_delta: bool, turn_ended: bool| ParsedStreamFrame {
            starts_tool: matches!(event, Some(StreamEvent::ToolUse { .. })),
            event,
            session_id: sid.clone(),
            is_delta,
            is_turn_summary,
            turn_ended,
            usage,
            usage_is_step_final,
            usage_updates_context,
            usage_dedup_id: usage_dedup_id.clone(),
        };
    let make =
        |event: Option<StreamEvent>, is_delta: bool| make_full(event, is_delta, is_turn_summary);

    if let Some(session_id) = sid.clone()
        && matches!(
            event_type,
            Some("system" | "init" | "session" | "thread.started" | "session_started") | None
        )
    {
        return make(Some(StreamEvent::SessionStarted { session_id }), false);
    }

    if matches!(event_type, Some("thinking" | "reasoning")) {
        // why: reasoning deltas must never leak into the visible assistant reply buffer
        return make(None, false);
    }

    if event_type == Some("step_update")
        && let Some(step) = v.get("step_update")
    {
        let step_type = step.get("step_type").and_then(serde_json::Value::as_str);
        if step_type == Some("agent_response")
            && let Some(delta) = step.get("text_delta").and_then(serde_json::Value::as_str)
        {
            let cleaned = sanitize_text_preserve_spaces(delta);
            if !cleaned.is_empty() {
                return make(Some(StreamEvent::Progress { text: cleaned }), true);
            }
        }
        if step_type == Some("tool")
            && let Some(raw_tool) = step
                .get("tool_name")
                .or_else(|| step.get("name"))
                .and_then(serde_json::Value::as_str)
        {
            let tool_name = sanitize_text(raw_tool);
            if !tool_name.is_empty() {
                return make(Some(StreamEvent::ToolUse { tool_name }), false);
            }
        }
        return make(None, false);
    }

    if let Some(err_val) = v.get("error")
        && !err_val.is_null()
        && let Some(reason) = extract_error_string(err_val)
    {
        return make(Some(StreamEvent::Failed { reason }), false);
    }
    if matches!(event_type, Some("error" | "turn.failed")) {
        let reason = v
            .get("errors")
            .and_then(extract_error_string)
            .or_else(|| v.get("message").and_then(extract_error_string))
            .or_else(|| v.get("text").and_then(extract_error_string))
            .or_else(|| v.get("detail").and_then(extract_error_string))
            .unwrap_or_default();
        return make(Some(StreamEvent::Failed { reason }), false);
    }

    if matches!(event_type, Some("result" | "done" | "complete")) {
        if let Some(res_obj) = v.get("result").filter(|r| r.is_object()) {
            let status_upper = res_obj
                .get("status")
                .and_then(serde_json::Value::as_str)
                .map(str::to_ascii_uppercase);
            if matches!(
                status_upper.as_deref(),
                Some("ERROR" | "CANCELED" | "FAILED")
            ) {
                let reason = res_obj
                    .get("error")
                    .and_then(extract_error_string)
                    .or_else(|| res_obj.get("message").and_then(extract_error_string))
                    .or_else(|| res_obj.get("response").and_then(extract_error_string))
                    .unwrap_or_default();
                return make(Some(StreamEvent::Failed { reason }), false);
            }
            if let Some(summary) = res_obj
                .get("response")
                .and_then(extract_content_blocks_text)
            {
                return make(Some(StreamEvent::Completed { summary }), false);
            }
        }
        if v.get("is_error")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
            || v.get("status")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|s| {
                    s.eq_ignore_ascii_case("error") || s.eq_ignore_ascii_case("canceled")
                })
        {
            let reason = v
                .get("errors")
                .and_then(extract_error_string)
                .or_else(|| v.get("result").and_then(extract_error_string))
                .or_else(|| v.get("error").and_then(extract_error_string))
                .or_else(|| v.get("message").and_then(extract_error_string))
                .or_else(|| v.get("detail").and_then(extract_error_string))
                .unwrap_or_default();
            return make(Some(StreamEvent::Failed { reason }), false);
        }
        let explicit = v
            .get("result")
            .and_then(extract_content_blocks_text)
            .or_else(|| v.get("response").and_then(extract_content_blocks_text))
            .or_else(|| v.get("text").and_then(extract_content_blocks_text))
            .or_else(|| v.get("message").and_then(extract_content_blocks_text));
        if let Some(summary) = explicit {
            return make(Some(StreamEvent::Completed { summary }), false);
        }
        return make(None, false);
    }

    if event_type == Some("turn.completed") {
        let explicit = v
            .get("result")
            .and_then(extract_content_blocks_text)
            .or_else(|| v.get("text").and_then(extract_content_blocks_text))
            .or_else(|| v.get("message").and_then(extract_content_blocks_text));
        return make(
            explicit.map(|summary| StreamEvent::Completed { summary }),
            false,
        );
    }

    if event_type == Some("assistant")
        && let Some(content) = v.pointer("/message/content")
    {
        let stop_reason = v
            .pointer("/message/stop_reason")
            .and_then(serde_json::Value::as_str);
        let tool_name = extract_tool_use_name(content);
        // why: a subagent finishing its own turn, or its text, says nothing about the main turn that is still running
        let is_subagent = v.get("parent_tool_use_id").is_some_and(|id| !id.is_null());
        if is_subagent && tool_name.is_none() {
            return make(None, false);
        }
        let ended = tool_name.is_none()
            && matches!(
                stop_reason,
                Some("end_turn" | "stop_sequence" | "max_tokens")
            );
        if !is_subagent && let Some(text) = extract_content_blocks_text(content) {
            let mut frame = make_full(Some(StreamEvent::Progress { text }), false, ended);
            frame.starts_tool = tool_name.is_some();
            return frame;
        }
        if let Some(tool_name) = tool_name {
            return make(Some(StreamEvent::ToolUse { tool_name }), false);
        }
        if ended {
            return make_full(None, false, true);
        }
    }

    if event_type == Some("item.started")
        && let Some(item) = v.get("item")
    {
        let item_type = item.get("type").and_then(serde_json::Value::as_str);
        let tool_name = match item_type {
            Some("command_execution") => Some("shell".to_string()),
            Some("file_change") => Some("edit_file".to_string()),
            Some("web_search") => Some("web_search".to_string()),
            Some("mcp_tool_call" | "tool_call") => item
                .get("tool")
                .or_else(|| item.get("name"))
                .and_then(serde_json::Value::as_str)
                .map(sanitize_text)
                .filter(|s| !s.is_empty())
                .or_else(|| Some("tool".to_string())),
            _ => None,
        };
        if let Some(tool_name) = tool_name {
            return make(Some(StreamEvent::ToolUse { tool_name }), false);
        }
    }

    if matches!(event_type, Some("tool_use" | "tool_execution_start"))
        && let Some(raw_tool) = v
            .get("name")
            .or_else(|| v.get("toolName"))
            .or_else(|| v.pointer("/part/tool"))
            .or_else(|| v.pointer("/part/name"))
            .and_then(serde_json::Value::as_str)
    {
        let tool_name = sanitize_text(raw_tool);
        if !tool_name.is_empty() {
            return make(Some(StreamEvent::ToolUse { tool_name }), false);
        }
    }

    if event_type == Some("item.completed")
        && let Some(item) = v.get("item")
    {
        let item_type = item.get("type").and_then(serde_json::Value::as_str);
        if item_type != Some("reasoning")
            && let Some(text) = item
                .get("text")
                .and_then(extract_content_blocks_text)
                .or_else(|| item.get("content").and_then(extract_content_blocks_text))
        {
            return make(Some(StreamEvent::Progress { text }), false);
        }
    }

    if event_type == Some("message") {
        let role = v.get("role").and_then(serde_json::Value::as_str);
        if matches!(role, Some("assistant" | "model") | None)
            && let Some(content) = v.get("content")
            && let Some(text) = extract_content_blocks_text(content)
        {
            let is_delta = v
                .get("delta")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            return make(Some(StreamEvent::Progress { text }), is_delta);
        }
    }

    if event_type == Some("message_update")
        && v.pointer("/assistantMessageEvent/type")
            .and_then(serde_json::Value::as_str)
            == Some("text_delta")
        && let Some(delta) = v
            .pointer("/assistantMessageEvent/delta")
            .and_then(serde_json::Value::as_str)
    {
        let cleaned = sanitize_text_preserve_spaces(delta);
        if !cleaned.is_empty() {
            return make(Some(StreamEvent::Progress { text: cleaned }), true);
        }
    }

    if event_type == Some("message_end")
        && v.pointer("/message/stopReason")
            .and_then(serde_json::Value::as_str)
            == Some("error")
    {
        let reason = v
            .pointer("/message/errorMessage")
            .and_then(extract_error_string)
            .unwrap_or_default();
        return make(Some(StreamEvent::Failed { reason }), false);
    }

    if event_type == Some("message_end")
        && v.pointer("/message/role")
            .and_then(serde_json::Value::as_str)
            == Some("assistant")
        && let Some(content) = v.pointer("/message/content")
        && let Some(text) = extract_content_blocks_text(content)
    {
        return make(Some(StreamEvent::Progress { text }), false);
    }

    if let Some(part_text) = v
        .pointer("/part/text")
        .and_then(extract_content_blocks_text)
    {
        return make(Some(StreamEvent::Progress { text: part_text }), false);
    }

    let text = v
        .get("text")
        .and_then(extract_content_blocks_text)
        .or_else(|| v.get("message").and_then(extract_content_blocks_text))
        .or_else(|| v.get("result").and_then(extract_content_blocks_text));
    make(text.map(|t| StreamEvent::Progress { text: t }), false)
}

#[must_use]
pub fn parse_stream_line(plan: ProviderPlan, raw_line: &str) -> Option<StreamEvent> {
    parse_stream_frame(plan, raw_line).event
}

fn sanitize_text(raw: &str) -> String {
    sanitize_text_preserve_spaces(raw).trim().to_string()
}

fn sanitize_text_preserve_spaces(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_STREAM_TEXT_BYTES));
    for ch in raw.chars() {
        if ch.is_control() && ch != '\n' && ch != '\t' {
            continue;
        }
        if matches!(
            ch,
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'
        ) {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_STREAM_TEXT_BYTES {
            break;
        }
        out.push(ch);
    }
    out
}
