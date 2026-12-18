//! Strongly-typed, versioned on-disk schema for session content logs (v2),
//! plus the flat trace DTO (`SessionLogEntry`) used by the frontend Trace Panel
//! and for reading legacy v1 log files.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ai::tokens::TokenUsage;

pub const SCHEMA_VERSION: u32 = 2;

pub const KIND_SETTINGS: &str = "session_settings";
pub const KIND_CONTEXT: &str = "context";
pub const KIND_USER_MESSAGE: &str = "user_message";
pub const KIND_ASSISTANT_TURN: &str = "assistant_turn";
pub const KIND_TOOL_CALL: &str = "tool_call";
pub const KIND_TURN_SUMMARY: &str = "turn_summary";
pub const KIND_ERROR: &str = "error";

/// Top-level v2 session log document stored at `logs/{session_id}.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionLogDocument {
    pub schema_version: u32,
    pub session_id: String,
    pub created_at: String,
    pub updated_at: String,
    pub summary: SessionSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<SessionConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub blobs: BTreeMap<String, ContentBlob>,
    #[serde(default)]
    pub rounds: Vec<RoundRecord>,
}

impl SessionLogDocument {
    pub fn new(session_id: String, now_iso: String) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            session_id,
            created_at: now_iso.clone(),
            updated_at: now_iso,
            summary: SessionSummary::default(),
            config: None,
            blobs: BTreeMap::new(),
            rounds: Vec::new(),
        }
    }

    /// Recompute aggregate counters and token totals from `rounds`.
    pub fn recompute_summary(&mut self) {
        let mut llm_calls = 0usize;
        let mut tool_calls = 0usize;
        let mut errors = 0usize;
        let mut total_duration_ms = 0i64;
        let mut usage = UsageRecord::default();

        for round in &self.rounds {
            errors += round.errors.len();
            if let Some(d) = round.duration_ms {
                total_duration_ms += d;
            }
            for step in &round.steps {
                llm_calls += 1;
                tool_calls += step.tools.len();
                for tool in &step.tools {
                    if tool.is_error {
                        errors += 1;
                    }
                }
                if let Some(ref u) = step.usage {
                    usage.accumulate(u);
                }
            }
            // If a round had no step-level usage (e.g. non-agentic single-shot
            // call that only logged turn_summary), fold round-level usage in.
            if round.steps.is_empty() {
                if let Some(ref u) = round.usage {
                    usage.accumulate(u);
                }
            }
        }

        self.summary = SessionSummary {
            rounds: self.rounds.len(),
            llm_calls,
            tool_calls,
            errors,
            duration_ms: (total_duration_ms > 0).then_some(total_duration_ms),
            usage: (!usage.is_empty()).then_some(usage),
        };
    }

    /// Remove any blobs not referenced by `config` or any remaining round.
    pub fn gc_blobs(&mut self) {
        let mut referenced = std::collections::HashSet::<String>::new();
        if let Some(ref cfg) = self.config {
            if let Some(ref sp_ref) = cfg.system_prompt_ref {
                referenced.insert(sp_ref.clone());
            }
        }
        for round in &self.rounds {
            if let Some(ref patch) = round.config_changes {
                if let Some(sp_ref) = patch.get("system_prompt_ref").and_then(Value::as_str) {
                    referenced.insert(sp_ref.to_string());
                }
            }
            for ctx_ref in &round.context_refs {
                referenced.insert(ctx_ref.clone());
            }
        }
        self.blobs.retain(|k, _| referenced.contains(k));
    }
}

/// High-level stats shown at the very top of the log file for quick inspection.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionSummary {
    pub rounds: usize,
    pub llm_calls: usize,
    pub tool_calls: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub errors: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageRecord>,
}

/// Baseline session configuration (stored once; rounds only record diffs).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_chain: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub extra: Map<String, Value>,
}

/// Content-addressed blob stored once per unique payload (system prompt or context).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContentBlob {
    pub kind: BlobKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub chars: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobKind {
    SystemPrompt,
    Context,
}

/// One user->assistant conversation round (grouped by `correlation_id`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundRecord {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub ts: i64,
    pub time: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub regenerate: bool,
    /// Only present when settings changed relative to the previous round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_changes: Option<Map<String, Value>>,
    /// References into `document.blobs` for context injected in this round.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<UserInputRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<ErrorRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserInputRecord {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Value>,
}

/// One LLM round-trip plus the tool calls executed as part of that turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepRecord {
    pub turn: u32,
    pub started_at: i64,
    pub duration_ms: i64,
    /// Only serialized when it differs from the round's effective model/provider/agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub videos: Vec<String>,
    /// Tool names requested by the model (only serialized if no `tools` records were attached).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requested_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolCallRecord>,
}

/// One tool execution nested inside its parent `StepRecord`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub name: String,
    pub started_at: i64,
    pub duration_ms: i64,
    pub input: Value,
    pub output: Value,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorRecord {
    pub ts: i64,
    pub time: String,
    pub message: String,
}

/// Compact token usage record (zero/missing fields are omitted).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<i64>,
}

impl UsageRecord {
    pub fn from_token_usage(u: &TokenUsage) -> Option<Self> {
        let rec = Self {
            prompt_tokens: u.prompt_tokens.filter(|&v| v > 0),
            completion_tokens: u.completion_tokens.filter(|&v| v > 0),
            total_tokens: u.total_tokens.filter(|&v| v > 0),
            cache_read_tokens: u.cache_read_tokens.filter(|&v| v > 0),
            cache_write_tokens: u.cache_write_tokens.filter(|&v| v > 0),
        };
        (!rec.is_empty()).then_some(rec)
    }

    pub fn is_empty(&self) -> bool {
        self.prompt_tokens.is_none()
            && self.completion_tokens.is_none()
            && self.total_tokens.is_none()
            && self.cache_read_tokens.is_none()
            && self.cache_write_tokens.is_none()
    }

    pub fn accumulate(&mut self, other: &Self) {
        add_opt(&mut self.prompt_tokens, other.prompt_tokens);
        add_opt(&mut self.completion_tokens, other.completion_tokens);
        add_opt(&mut self.total_tokens, other.total_tokens);
        add_opt(&mut self.cache_read_tokens, other.cache_read_tokens);
        add_opt(&mut self.cache_write_tokens, other.cache_write_tokens);
    }
}

fn add_opt(dst: &mut Option<i64>, src: Option<i64>) {
    if let Some(v) = src {
        *dst = Some(dst.unwrap_or(0) + v);
    }
}

/// Typed input accepted by [`crate::ai::session_log::SessionLogger::log_settings`].
#[derive(Debug, Clone, Default)]
pub struct SessionSettingsSnapshot {
    pub system_prompt: String,
    pub model: String,
    pub provider: String,
    pub agent_type: String,
    pub agent_chain: Value,
    pub generation_params: Value,
    pub thinking_enabled: Option<bool>,
    pub thinking_effort: Option<String>,
    pub regenerate: bool,
}

impl From<SessionSettingsSnapshot> for Value {
    fn from(s: SessionSettingsSnapshot) -> Self {
        let mut map = Map::new();
        map.insert("system_prompt".into(), Value::String(s.system_prompt));
        map.insert("model".into(), Value::String(s.model));
        map.insert("provider".into(), Value::String(s.provider));
        map.insert("agent_type".into(), Value::String(s.agent_type));
        if !s.agent_chain.is_null() {
            map.insert("agent_chain".into(), s.agent_chain);
        }
        if !s.generation_params.is_null() {
            map.insert("generation_params".into(), s.generation_params);
        }
        if let Some(enabled) = s.thinking_enabled {
            map.insert("thinking_enabled".into(), Value::Bool(enabled));
        }
        if let Some(effort) = s.thinking_effort {
            map.insert("thinking_effort".into(), Value::String(effort));
        }
        if s.regenerate {
            map.insert("regenerate".into(), Value::Bool(true));
        }
        Value::Object(map)
    }
}

/// Flat trace entry DTO returned by `get_session_trace` to the frontend
/// `TracePanel`, and also used to deserialize legacy v1 session log files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionLogEntry {
    pub id: String,
    pub ts: i64,
    pub kind: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_index: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    pub data: Value,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_usize(n: &usize) -> bool {
    *n == 0
}
