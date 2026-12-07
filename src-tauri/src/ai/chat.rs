use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::ai::parameters::GenerationParameters;
use crate::ai::tokens::TokenUsage;

#[derive(Debug, Clone, Default)]
pub struct StreamDelta {
    pub text: Option<String>,
    pub thinking: Option<String>,
    /// Incremental tool-call argument fragment. Populated only by providers
    /// that stream `tool_calls` deltas (OpenAI Chat Completions / OpenRouter).
    /// Lets the UI render a tool card's input as it arrives, before the turn
    /// completes and the final [`ProviderToolCall`] is assembled.
    pub tool_call: Option<ToolCallDelta>,
}

/// A single streamed slice of a tool call's arguments.
///
/// `id` / `name` carry the call identity (known from the first delta);
/// `arguments` is just the fragment received in this chunk, not the full
/// accumulated string. The renderer accumulates fragments keyed by `id`.
#[derive(Debug, Clone, Default)]
pub struct ToolCallDelta {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

impl StreamDelta {
    pub fn text(text: String) -> Self {
        Self {
            text: Some(text),
            thinking: None,
            tool_call: None,
        }
    }

    pub fn thinking(thinking: String) -> Self {
        Self {
            text: None,
            thinking: Some(thinking),
            tool_call: None,
        }
    }

    pub fn tool_call(id: String, name: String, arguments: String) -> Self {
        Self {
            text: None,
            thinking: None,
            tool_call: Some(ToolCallDelta {
                id,
                name,
                arguments,
            }),
        }
    }
}

/// Emit one [`StreamDelta::thinking`] per Unicode scalar so the UI can animate
/// a typewriter effect (upstream often batches several characters per chunk).
pub fn emit_thinking_deltas(cb: &TextDeltaCallback, chunk: &str) {
    for ch in chunk.chars() {
        (cb)(StreamDelta::thinking(ch.to_string()));
    }
}

/// Same typewriter split for assistant body text. Volcengine Responses often
/// batches `output_text` into large chunks (or only on `*.done` /
/// `response.completed`); without this the UI looks like a one-shot dump
/// while thinking still appears to stream.
pub fn emit_text_deltas(cb: &TextDeltaCallback, chunk: &str) {
    for ch in chunk.chars() {
        (cb)(StreamDelta::text(ch.to_string()));
    }
}

pub type TextDeltaCallback = Arc<dyn Fn(StreamDelta) + Send + Sync + 'static>;

#[derive(Debug, Clone)]
pub struct ImageResult {
    pub bytes: Vec<u8>,
    pub mime: String,
}

#[derive(Debug, Clone)]
pub struct MediaResult {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration: Option<f64>,
}

/// Drop duplicate raster outputs (`bytes` + `mime` identical), preserving first-seen order.
///
/// Gemini / OpenRouter multimodal streams often expose the same image twice: structured
/// `inline_data` (or equivalent) plus a `data:image/...` URL in markdown `content`; both get
/// collected into [`ImageResult`] and would otherwise create duplicate DB rows and UI plates.
pub fn dedupe_image_results(images: Vec<ImageResult>) -> Vec<ImageResult> {
    let mut out = Vec::with_capacity(images.len());
    for img in images {
        let dup = out
            .iter()
            .any(|e: &ImageResult| e.mime == img.mime && e.bytes == img.bytes);
        if !dup {
            out.push(img);
        }
    }
    out
}

pub fn dedupe_media_results(media: Vec<MediaResult>) -> Vec<MediaResult> {
    let mut out = Vec::with_capacity(media.len());
    for item in media {
        let duplicate = out.iter().any(|existing: &MediaResult| {
            existing.mime == item.mime && existing.bytes == item.bytes
        });
        if !duplicate {
            out.push(item);
        }
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct GenerateResponse {
    pub images: Vec<ImageResult>,
    pub videos: Vec<MediaResult>,
    pub text: Option<String>,
    /// Model reasoning / extended-thinking text when the provider returns
    /// it separately from the visible assistant reply (OpenAI `reasoning`,
    /// Responses API reasoning stream, Claude `thinking` blocks, ...).
    pub thinking_content: Option<String>,
    pub usage: TokenUsage,
    /// Tool-use requests the model emitted on this turn.
    ///
    /// Image-generation providers (`openai`, `gemini`, `grok`, `ark`)
    /// leave this empty. Text providers that support function/tool
    /// calling (`claude`, `openai-responses`) populate it so the agent
    /// query loop can dispatch into [`crate::ai::agent::tools::ToolPool`].
    pub tool_calls: Vec<ProviderToolCall>,
    /// Upstream Responses API `response.id` when the provider returns one
    /// (used for Volcengine Session cache chaining via `previous_response_id`).
    pub response_id: Option<String>,
}

/// A model-emitted tool invocation request. Mirrors the OpenAI
/// `tool_calls[].function` / Anthropic `tool_use` shapes after
/// provider-side normalisation.
#[derive(Debug, Clone)]
pub struct ProviderToolCall {
    /// Provider-supplied tool-call id; opaque, just round-trip it.
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
    /// Gemini 3 / Vertex thinking models attach a `thoughtSignature` to
    /// `functionCall` parts. It must be echoed on the next request or
    /// Vertex returns HTTP 400. Other providers leave this `None`.
    pub thought_signature: Option<String>,
}

impl ProviderToolCall {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: serde_json::Value,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments,
            thought_signature: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AttachmentBytes {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub media_role: Option<String>,
    pub source_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HistoryTurn {
    pub role: String,
    pub text: Option<String>,
    pub images: Vec<AttachmentBytes>,
    /// Reasoning/thinking text from a prior assistant turn.
    /// Required by some providers (e.g. DeepSeek thinking mode) when
    /// replaying conversation history that originally contained it.
    pub thinking_content: Option<String>,
    /// Ordered timeline reconstructed from a prior assistant turn's
    /// `blocks` (or persisted `timeline`). Providers replay assistant
    /// history segment-by-segment: `Text` becomes a plain assistant
    /// message, `ToolRound` becomes native `assistant{tool_calls}` +
    /// tool-result messages, `AgentStage` is dropped. This is what keeps
    /// host-only tool transcripts out of the model-visible history.
    /// Empty for user turns and for synthetic/meta turns.
    pub timeline: Vec<TimelineSegment>,
}

#[derive(Debug, Clone)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub sdk: String,
    pub endpoint: String,
    pub api_key: String,
    /// See [`crate::data::settings::ModelProvider::context_cache_enabled`].
    pub context_cache_enabled: bool,
    /// Vertex `safetySettings` threshold (`off`/`none`/`high`/`medium`/`low`).
    pub safety_threshold: Option<String>,
    /// Vertex PayGo tier: `priority` or `priority_only`. `None` is Standard.
    pub paygo: Option<String>,
    /// When true and SDK is `vertex`, use Vertex Batch Prediction jobs.
    pub batch_mode: bool,
    /// GCS bucket / prefix for Vertex batch input & output JSONL.
    pub batch_gcs_bucket: String,
}

/// Tool description exposed to the model. Provider-agnostic — each
/// provider serialises this into its own native shape (OpenAI
/// `tools[].function`, Anthropic `tools[]`, ...).
#[derive(Debug, Clone)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,
}

/// Schema actually sent to the model.
///
/// Copies each object schema's `properties` insertion order into Gemini's
/// `propertyOrdering` field. Without it, Gemini (and several OpenAI-compat
/// Gemini proxies) emit function-call keys alphabetically — so `new_string`
/// is generated before `old_string`. OpenAI / Claude ignore the unknown
/// keyword. Existing `propertyOrdering` is left untouched.
pub fn with_declared_property_order(schema: &serde_json::Value) -> serde_json::Value {
    let mut out = schema.clone();
    stamp_property_ordering(&mut out);
    out
}

fn stamp_property_ordering(schema: &mut serde_json::Value) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };

    let declared: Vec<String> = obj
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    if !declared.is_empty() && !obj.contains_key("propertyOrdering") {
        obj.insert(
            "propertyOrdering".into(),
            serde_json::Value::Array(
                declared
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        );
    }

    if let Some(props) = obj
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        let names: Vec<String> = props.keys().cloned().collect();
        for name in names {
            if let Some(child) = props.get_mut(&name) {
                stamp_property_ordering(child);
            }
        }
    }
    if let Some(items) = obj.get_mut("items") {
        stamp_property_ordering(items);
    }
}

/// Tool result the host sends back on the next turn. Mirrors OpenAI's
/// `role: "tool"` message and Anthropic's `tool_result` content block.
#[derive(Debug, Clone)]
pub struct ToolResultMessage {
    pub tool_call_id: String,
    pub content: serde_json::Value,
    /// Consumed by providers that flag tool errors explicitly (e.g.
    /// Anthropic's `tool_result.is_error`). OpenAI ignores it — error
    /// state is implicit in the textual content.
    pub is_error: bool,
}

/// One completed tool-call round within the current user prompt.
///
/// The MainAgent query loop appends here after each tool round so the
/// next provider call sees the full in-turn history, not just the latest
/// `pending_assistant_turn` / `tool_results` pair.
#[derive(Debug, Clone, Default)]
pub struct ToolChainRound {
    pub assistant: PendingAssistantTurn,
    pub results: Vec<ToolResultMessage>,
}

/// The immediately preceding assistant turn that emitted tool calls.
///
/// Providers that require the full call/response chain in the message
/// stream (OpenAI strict mode, Anthropic, Gemini) emit this between the
/// existing `history` and any `tool_results` so the conversation reads:
///
/// ```text
/// ... history ... → user prompt → [tool_chain...] → assistant{text + tool_calls} → tool_results
/// ```
///
/// `None` ⇒ this is the first turn (or a turn after no tool_use), so no
/// extra message is required.
#[derive(Debug, Clone, Default)]
pub struct PendingAssistantTurn {
    pub text: Option<String>,
    /// DeepSeek / OpenAI-compat: prior-turn `reasoning_content` must be
    /// echoed on the assistant message when continuing after `tool_calls`.
    pub thinking_content: Option<String>,
    pub tool_calls: Vec<ProviderToolCall>,
}

/// One ordered segment of a reconstructed assistant turn, shared by
/// LLM history replay and (potentially) frontend rendering. Persisted
/// under `params.timeline` and rebuilt from `blocks` for legacy rows —
/// see [`crate::ai::block_timeline`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimelineSegment {
    AgentStage {
        #[serde(rename = "agentType")]
        agent_type: String,
        index: u32,
    },
    Text {
        text: String,
        /// DeepSeek / Kimi: final-answer (or thinking-only) turns must echo
        /// prior `reasoning_content` on replay when the turn involved tools
        /// or the model requires preserved thinking.
        #[serde(
            rename = "thinkingContent",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        thinking_content: Option<String>,
    },
    ToolRound {
        #[serde(
            rename = "assistantText",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        assistant_text: Option<String>,
        #[serde(
            rename = "thinkingContent",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        thinking_content: Option<String>,
        calls: Vec<TimelineToolCall>,
        results: Vec<TimelineToolResult>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
    #[serde(
        rename = "thoughtSignature",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub thought_signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineToolResult {
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    pub content: serde_json::Value,
    #[serde(rename = "isError")]
    pub is_error: bool,
}

impl TimelineSegment {
    /// Convert a `ToolRound` segment into a provider-ready [`ToolChainRound`]
    /// so history replay can reuse the same native serialization used for
    /// the in-flight tool loop. Returns `None` for non-`ToolRound` segments.
    pub fn to_tool_round(&self) -> Option<ToolChainRound> {
        let Self::ToolRound {
            assistant_text,
            thinking_content,
            calls,
            results,
        } = self
        else {
            return None;
        };
        Some(ToolChainRound {
            assistant: PendingAssistantTurn {
                text: assistant_text.clone(),
                thinking_content: thinking_content.clone(),
                tool_calls: calls
                    .iter()
                    .map(|c| ProviderToolCall {
                        id: c.id.clone(),
                        name: c.name.clone(),
                        arguments: c.arguments.clone(),
                        thought_signature: c.thought_signature.clone(),
                    })
                    .collect(),
            },
            results: results
                .iter()
                .map(|r| ToolResultMessage {
                    tool_call_id: r.tool_call_id.clone(),
                    content: r.content.clone(),
                    is_error: r.is_error,
                })
                .collect(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub provider: ProviderConfig,
    pub model: String,
    pub prompt: String,
    pub attachments: Vec<AttachmentBytes>,
    pub system_prompt: String,
    pub history: Vec<HistoryTurn>,
    pub parameters: GenerationParameters,
    /// Tools the model is allowed to call this turn. Empty ⇒ no tool
    /// schema is sent; provider behaviour falls back to plain chat.
    pub tools: Vec<ToolDefinition>,
    /// Completed tool rounds for the current user prompt (MainAgent
    /// internal loop). Serialized after `prompt`, before the in-flight
    /// `pending_assistant_turn` / `tool_results` pair.
    pub tool_chain: Vec<ToolChainRound>,
    /// Replies to `tool_use` blocks emitted on the previous turn. Each
    /// entry is inserted into the provider message stream in the order
    /// listed; ordering matches the parent turn's tool_use ids.
    pub tool_results: Vec<ToolResultMessage>,
    /// The assistant turn that produced the `tool_results` above. Must
    /// be threaded back into the message stream — see
    /// [`PendingAssistantTurn`].
    pub pending_assistant_turn: Option<PendingAssistantTurn>,
    /// When set, Volcengine Responses Session-cache continuations send only
    /// delta input under this `previous_response_id`.
    pub previous_response_id: Option<String>,
    /// Request-level mirror of provider `context_cache_enabled` after
    /// Volcengine / SDK gating in the router.
    pub context_cache_enabled: bool,
    /// Maximum prompt+completion tokens the target model accepts, when known.
    ///
    /// Sourced from the session's resolved model catalog entry. Used by the
    /// composer's context ring and persisted when an upstream overflow
    /// reports the model's real window. `None` means the window is unknown.
    pub context_window: Option<i64>,
    /// Live TodoList checklist. Providers MUST emit this as the last user
    /// message so a long transcript cannot bury unfinished items. `None`
    /// when this run has no list.
    pub todo_snapshot: Option<String>,
    /// OpenRouter `provider.only` slugs. Empty means automatic load balancing.
    pub route_providers: Vec<String>,
    /// Tool names to force on the opening Vertex turn via
    /// `functionCallingConfig.mode = ANY`. Empty means no force.
    /// Later turns of the same run drop the constraint so the model can
    /// finish in prose. Other SDKs ignore this field.
    pub forced_tools: Vec<String>,
    /// Mid-conversation system directives (lazy skills, phase transitions,
    /// persona handoffs, anti-loop corrections, anti-drift refreshes, UI
    /// preference diffs) injected without mutating top-level `system_prompt`.
    pub mid_system_directives: Vec<crate::ai::agent::core::directive::SystemDirective>,
}

impl ChatRequest {
    /// Trimmed live TodoList text, if this request carries one.
    pub fn todo_snapshot_text(&self) -> Option<&str> {
        self.todo_snapshot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Turn-boundary directives (phase switch, persona handoff, lazy skills,
    /// anti-drift refresh, preference changes) placed directly BEFORE `prompt`
    /// so `[history, pre_user_directives, prompt]` stays byte-identical across
    /// every tool round of the turn.
    pub fn pre_user_directives(&self) -> Vec<&crate::ai::agent::core::directive::SystemDirective> {
        self.mid_system_directives
            .iter()
            .filter(|d| !d.is_in_loop())
            .collect()
    }

    /// In-loop directives (`LoopCorrection`, `PermissionUpdate`) emitted after
    /// `tool_results` as `<system-reminder>` user messages (never `role: "system"`
    /// after `function_result`).
    pub fn in_loop_directives(&self) -> Vec<&crate::ai::agent::core::directive::SystemDirective> {
        self.mid_system_directives
            .iter()
            .filter(|d| d.is_in_loop())
            .collect()
    }

    /// Rendered `<system-reminder>` combining all turn-boundary directives.
    pub fn pre_user_reminder_text(&self) -> Option<String> {
        let items: Vec<_> = self.pre_user_directives().into_iter().cloned().collect();
        crate::ai::agent::core::directive::render_directives_as_reminder(&items)
    }

    /// Rendered `<system-reminder>` combining all in-loop directives.
    pub fn in_loop_reminder_text(&self) -> Option<String> {
        let items: Vec<_> = self.in_loop_directives().into_iter().cloned().collect();
        crate::ai::agent::core::directive::render_directives_as_reminder(&items)
    }

    /// Rendered `<system-reminder>` fallback combining all `mid_system_directives`.
    #[allow(dead_code)]
    pub fn mid_system_reminder_text(&self) -> Option<String> {
        crate::ai::agent::core::directive::render_directives_as_reminder(
            &self.mid_system_directives,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::with_declared_property_order;
    use serde_json::json;

    #[test]
    fn stamps_properties_insertion_order() {
        let schema = json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "old_string": { "type": "string" },
                "new_string": { "type": "string" },
                "replace_all": { "type": "boolean" }
            }
        });
        assert_eq!(
            with_declared_property_order(&schema)["propertyOrdering"],
            json!(["path", "old_string", "new_string", "replace_all"])
        );
    }

    #[test]
    fn keeps_explicit_property_ordering() {
        let schema = json!({
            "type": "object",
            "properties": { "b": {}, "a": {} },
            "propertyOrdering": ["b", "a"]
        });
        assert_eq!(
            with_declared_property_order(&schema)["propertyOrdering"],
            json!(["b", "a"])
        );
    }

    #[test]
    fn stamps_nested_object_properties() {
        let schema = json!({
            "type": "object",
            "properties": {
                "outer": {
                    "type": "object",
                    "properties": {
                        "first": { "type": "string" },
                        "second": { "type": "string" }
                    }
                }
            }
        });
        let stamped = with_declared_property_order(&schema);
        assert_eq!(stamped["propertyOrdering"], json!(["outer"]));
        assert_eq!(
            stamped["properties"]["outer"]["propertyOrdering"],
            json!(["first", "second"])
        );
    }
}
