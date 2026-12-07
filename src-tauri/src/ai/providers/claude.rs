use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde_json::{json, Map, Value};

use crate::ai::chat::{
    AttachmentBytes, ChatRequest, GenerateResponse, HistoryTurn, PendingAssistantTurn,
    ToolResultMessage,
};
use crate::ai::providers::{ChatProvider, ProviderFuture, CLAUDE_SDK};
use crate::ai::tokens::TokenUsage;
use crate::error::{AppError, AppResult};

const ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_MAX_TOKENS: i64 = 4096;

pub struct ClaudeProvider;

impl ClaudeProvider {
    pub fn new() -> Self {
        Self
    }
}

impl ChatProvider for ClaudeProvider {
    fn sdk(&self) -> &'static str {
        CLAUDE_SDK
    }

    fn chat<'a>(&'a self, request: ChatRequest) -> ProviderFuture<'a> {
        Box::pin(async move { generate(request).await })
    }
}

async fn generate(request: ChatRequest) -> AppResult<GenerateResponse> {
    let body = build_body(&request);
    let provider_label = provider_label(&request);

    let client = crate::ai::providers::build_chat_client()?;

    let resp = client
        .post(&request.provider.endpoint)
        .header("Content-Type", "application/json")
        .header("anthropic-version", ANTHROPIC_VERSION)
        .header("x-api-key", &request.provider.api_key)
        .json(&body)
        .send()
        .await?;

    let status = resp.status();
    let txt = resp.text().await?;
    if !status.is_success() {
        return Err(AppError::Upstream(format!(
            "{} HTTP {}: {}",
            provider_label,
            status,
            upstream_error_message(&txt)
        )));
    }
    parse_response(&txt)
}

fn provider_label(request: &ChatRequest) -> String {
    if request.provider.name.trim().is_empty() {
        request.provider.id.clone()
    } else {
        format!("{} ({})", request.provider.name, request.provider.id)
    }
}

fn build_body(request: &ChatRequest) -> Value {
    use crate::ai::chat::TimelineSegment;
    let mut messages: Vec<Value> = Vec::new();
    for turn in &request.history {
        if turn.role == "assistant" && !turn.timeline.is_empty() {
            // Replay the prior assistant turn segment-by-segment so tool
            // history reads as native tool_use / tool_result blocks rather
            // than a leak-prone plain-text transcript. AgentStage markers
            // are host-only and dropped.
            for seg in &turn.timeline {
                match seg {
                    TimelineSegment::Text { text, .. } => {
                        let t = text.trim();
                        if !t.is_empty() {
                            messages.push(message_from_parts("assistant", Some(t), &[]));
                        }
                    }
                    TimelineSegment::ToolRound { .. } => {
                        if let Some(round) = seg.to_tool_round() {
                            append_claude_assistant_tool_turn(&mut messages, &round.assistant);
                            append_claude_tool_results(&mut messages, &round.results);
                        }
                    }
                    TimelineSegment::AgentStage { .. } => {}
                }
            }
        } else if let Some(message) = history_turn_to_message(turn) {
            messages.push(message);
        }
    }
    let mut user_msg = message_from_parts("user", Some(&request.prompt), &request.attachments);
    if let Some(reminder) = request.pre_user_reminder_text() {
        match user_msg.get_mut("content") {
            Some(Value::Array(blocks)) => {
                blocks.insert(0, json!({ "type": "text", "text": reminder }));
            }
            Some(Value::String(s)) => {
                if s.trim().is_empty() {
                    *s = reminder;
                } else {
                    *s = format!("{reminder}\n\n{s}");
                }
            }
            _ => {}
        }
    }
    messages.push(user_msg);

    for round in &request.tool_chain {
        append_claude_assistant_tool_turn(&mut messages, &round.assistant);
        append_claude_tool_results(&mut messages, &round.results);
    }
    if let Some(pending) = &request.pending_assistant_turn {
        append_claude_assistant_tool_turn(&mut messages, pending);
    }
    if !request.tool_results.is_empty() {
        append_claude_tool_results(&mut messages, &request.tool_results);
    }
    append_claude_in_loop_directives(&mut messages, request);
    append_claude_todo_snapshot(&mut messages, request);

    let mut body = json!({
        "model": request.model,
        "max_tokens": request.parameters.model.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
        "messages": messages,
    });
    let map = body.as_object_mut().unwrap();
    let sys = request.system_prompt.trim();
    if !sys.is_empty() {
        map.insert("system".into(), Value::String(sys.to_string()));
    }
    if !request.tools.is_empty() {
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": crate::ai::chat::with_declared_property_order(&t.schema),
                })
            })
            .collect();
        map.insert("tools".into(), Value::Array(tools));
    }
    apply_params(map, request);
    body
}

fn append_claude_assistant_tool_turn(messages: &mut Vec<Value>, pending: &PendingAssistantTurn) {
    let mut content: Vec<Value> = Vec::new();
    if let Some(text) = pending
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        content.push(json!({ "type": "text", "text": text }));
    }
    for tc in &pending.tool_calls {
        content.push(json!({
            "type": "tool_use",
            "id": tc.id,
            "name": tc.name,
            "input": tc.arguments,
        }));
    }
    if !content.is_empty() {
        messages.push(json!({ "role": "assistant", "content": content }));
    }
}

fn append_claude_tool_results(messages: &mut Vec<Value>, tool_results: &[ToolResultMessage]) {
    if tool_results.is_empty() {
        return;
    }
    let blocks: Vec<Value> = tool_results
        .iter()
        .map(|tr| {
            let content = match &tr.content {
                Value::String(s) => Value::String(s.clone()),
                other => Value::String(other.to_string()),
            };
            let mut b = json!({
                "type": "tool_result",
                "tool_use_id": tr.tool_call_id,
                "content": content,
            });
            if tr.is_error {
                b.as_object_mut()
                    .unwrap()
                    .insert("is_error".into(), Value::Bool(true));
            }
            b
        })
        .collect();
    messages.push(json!({ "role": "user", "content": blocks }));
}

fn append_claude_in_loop_directives(messages: &mut Vec<Value>, request: &ChatRequest) {
    let Some(reminder) = request.in_loop_reminder_text() else {
        return;
    };
    if let Some(last) = messages.last_mut() {
        if last.get("role").and_then(|r| r.as_str()) == Some("user") {
            match last.get_mut("content") {
                Some(Value::Array(blocks)) => {
                    blocks.push(json!({ "type": "text", "text": reminder }));
                    return;
                }
                Some(Value::String(s)) => {
                    s.push_str("\n\n");
                    s.push_str(&reminder);
                    return;
                }
                _ => {}
            }
        }
    }
    messages.push(json!({
        "role": "user",
        "content": [{ "type": "text", "text": reminder }]
    }));
}

/// Anthropic requires alternating roles; tool_result is already a user
/// message, so fold the live checklist into that last user turn when we can.
fn append_claude_todo_snapshot(messages: &mut Vec<Value>, request: &ChatRequest) {
    let Some(snap) = request.todo_snapshot_text() else {
        return;
    };
    if let Some(last) = messages.last_mut() {
        if last.get("role").and_then(|r| r.as_str()) == Some("user") {
            match last.get_mut("content") {
                Some(Value::Array(blocks)) => {
                    blocks.push(json!({ "type": "text", "text": snap }));
                    return;
                }
                Some(Value::String(s)) => {
                    s.push_str("\n\n");
                    s.push_str(snap);
                    return;
                }
                _ => {}
            }
        }
    }
    messages.push(json!({
        "role": "user",
        "content": [{ "type": "text", "text": snap }]
    }));
}

fn history_turn_to_message(turn: &HistoryTurn) -> Option<Value> {
    let text = turn.text.as_deref();
    if text.map(|s| s.trim().is_empty()).unwrap_or(true) && turn.images.is_empty() {
        return None;
    }
    let role = if turn.role == "assistant" {
        "assistant"
    } else {
        "user"
    };
    let images: &[AttachmentBytes] = if role == "user" { &turn.images } else { &[] };
    Some(message_from_parts(role, text, images))
}

fn message_from_parts(role: &str, text: Option<&str>, attachments: &[AttachmentBytes]) -> Value {
    if attachments.is_empty() {
        return json!({ "role": role, "content": text.unwrap_or_default() });
    }

    let mut content: Vec<Value> = Vec::new();
    for attachment in attachments {
        content.push(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": attachment.mime.as_str(),
                "data": B64.encode(&attachment.bytes),
            }
        }));
    }
    if let Some(text) = text {
        if !text.trim().is_empty() {
            content.push(json!({ "type": "text", "text": text }));
        }
    }
    json!({ "role": role, "content": content })
}

fn apply_params(map: &mut Map<String, Value>, request: &ChatRequest) {
    if let Some(v) = request.parameters.model.temperature {
        map.insert("temperature".into(), json!(v));
    }
    if let Some(v) = request.parameters.model.top_p {
        map.insert("top_p".into(), json!(v));
    }
    if let Some(effort) = request.parameters.model.resolved_thinking_effort() {
        map.insert(
            "output_config".into(),
            json!({
                "effort": effort,
            }),
        );
    }
}

fn parse_response(txt: &str) -> AppResult<GenerateResponse> {
    if txt.is_empty() {
        return Err(AppError::Upstream(
            "upstream returned an empty response body".into(),
        ));
    }
    let v: Value = serde_json::from_str(txt).map_err(|err| {
        AppError::Upstream(format!(
            "failed to parse upstream JSON response: {}; body_bytes={}",
            err,
            txt.len()
        ))
    })?;
    if let Some(msg) = v.pointer("/error/message").and_then(Value::as_str) {
        return Err(AppError::Upstream(msg.to_string()));
    }

    let content_array = assistant_content_blocks(&v);
    let mut parts: Vec<String> = Vec::new();
    let mut thinking_parts: Vec<String> = Vec::new();
    let mut tool_calls: Vec<crate::ai::chat::ProviderToolCall> = Vec::new();
    let mut other_content_types: Vec<String> = Vec::new();
    if let Some(content) = content_array {
        for item in content {
            match item.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            parts.push(trimmed.to_string());
                        }
                    }
                }
                Some("thinking") | Some("redacted_thinking") => {
                    if let Some(text) = item.get("thinking").and_then(Value::as_str) {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            thinking_parts.push(trimmed.to_string());
                        }
                    }
                }
                Some("tool_use") => {
                    let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
                    let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
                    if id.is_empty() || name.is_empty() {
                        continue;
                    }
                    let input = item.get("input").cloned().unwrap_or(Value::Null);
                    tool_calls.push(crate::ai::chat::ProviderToolCall::new(
                        id.to_string(),
                        name.to_string(),
                        input,
                    ));
                }
                Some(t) => other_content_types.push(t.to_string()),
                None => other_content_types.push("(no type)".to_string()),
            }
        }
    }

    let text = if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    };

    let thinking_content = if thinking_parts.is_empty() {
        None
    } else {
        Some(thinking_parts.join("\n\n"))
    };

    if text.is_none() && tool_calls.is_empty() && thinking_content.is_none() {
        return Err(AppError::Upstream(format!(
            "upstream response did not contain generated text, tool_use, or thinking. {}",
            empty_response_details(&v, content_array, &other_content_types)
        )));
    }

    Ok(GenerateResponse {
        images: Vec::new(),
        videos: Vec::new(),
        text,
        thinking_content,
        usage: usage(&v),
        tool_calls,
        response_id: None,
    })
}

/// Anthropic Messages API returns `content` on the root object; some proxies nest it under `message`.
fn assistant_content_blocks(v: &Value) -> Option<&Vec<Value>> {
    if let Some(arr) = v.get("content").and_then(Value::as_array) {
        return Some(arr);
    }
    v.get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
}

fn usage(v: &Value) -> TokenUsage {
    let usage = v.get("usage").unwrap_or(&Value::Null);
    let prompt = usage.get("input_tokens").and_then(Value::as_i64);
    let completion = usage.get("output_tokens").and_then(Value::as_i64);
    let cache_read = usage
        .get("cache_read_input_tokens")
        .and_then(Value::as_i64)
        .filter(|n| *n > 0);
    let cache_write = usage
        .get("cache_creation_input_tokens")
        .and_then(Value::as_i64)
        .filter(|n| *n > 0);
    // Anthropic reports cache tokens separately from `input_tokens`.
    let total = match (prompt, completion, cache_read, cache_write) {
        (p, c, r, w) => {
            let sum = p.unwrap_or(0) + c.unwrap_or(0) + r.unwrap_or(0) + w.unwrap_or(0);
            if p.is_some() || c.is_some() || r.is_some() || w.is_some() {
                Some(sum)
            } else {
                None
            }
        }
    };
    TokenUsage {
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: total,
        last_prompt_tokens: None,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
    }
}

fn upstream_error_message(txt: &str) -> String {
    match serde_json::from_str::<Value>(txt) {
        Ok(v) => v
            .pointer("/error/message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| txt.to_string()),
        Err(_) => txt.to_string(),
    }
}

fn empty_response_details(
    v: &Value,
    content: Option<&Vec<Value>>,
    other_types: &[String],
) -> String {
    let mut details = Vec::new();
    if let Some(stop_reason) = v.get("stop_reason").and_then(Value::as_str) {
        details.push(format!("stop_reason={stop_reason}"));
    }

    match content {
        None => {
            if v.get("choices").is_some() {
                details.push(
                    "body has \"choices\" (OpenAI shape); use OpenAI SDK provider for this endpoint"
                        .to_string(),
                );
            } else {
                details.push(
                    "no assistant content[] (need top-level \"content\" or \"message\".\"content\" per Anthropic Messages API)"
                        .to_string(),
                );
            }
        }
        Some(arr) if arr.is_empty() => {
            details.push("assistant content[] is empty".to_string());
        }
        Some(_) => {}
    }

    if !other_types.is_empty() {
        details.push(format!(
            "non-text blocks only (ignored): {}",
            other_types.join(", ")
        ));
    }

    if let Some(obj) = v.as_object() {
        let keys = obj.keys().take(12).cloned().collect::<Vec<_>>().join(", ");
        details.push(format!("top-level keys: {keys}"));
    }

    format!("details: {}", details.join("; "))
}
