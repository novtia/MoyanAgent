use serde_json::{json, Value};

use crate::ai::chat::{
    AttachmentBytes, ChatRequest, HistoryTurn, PendingAssistantTurn, ToolResultMessage,
};

use super::super::common::data_url;
use super::super::openrouter::{
    apply_openrouter_provider_routing, is_openrouter_endpoint, openrouter_wants_image_output,
};

pub(crate) fn build_chat_body(request: &ChatRequest, allow_image_parts: bool) -> Value {
    let user_content = chat_content(
        &request.prompt,
        &request.attachments,
        allow_image_parts,
        true,
    );

    let mut messages: Vec<Value> = Vec::new();
    let sys = request.system_prompt.trim();
    // Echo applies its own system prompt server-side and rejects any
    // client-supplied one, so for that endpoint the system text is folded into
    // the first user turn after `messages` is assembled.
    let echo = is_echo_endpoint(&request.provider.endpoint);
    if !sys.is_empty() && !echo {
        messages.push(json!({ "role": "system", "content": sys }));
    }
    for turn in &request.history {
        if turn.role == "assistant" && !turn.timeline.is_empty() {
            // Replay the prior assistant turn segment-by-segment so tool
            // history reads as native assistant{tool_calls} + role:"tool"
            // messages rather than a leak-prone plain-text transcript.
            // AgentStage markers are host-only and dropped.
            for seg in &turn.timeline {
                match seg {
                    crate::ai::chat::TimelineSegment::Text {
                        text,
                        thinking_content,
                    } => {
                        append_openai_assistant_text_turn(
                            &mut messages,
                            text,
                            thinking_content.as_deref(),
                        );
                    }
                    crate::ai::chat::TimelineSegment::ToolRound { .. } => {
                        if let Some(round) = seg.to_tool_round() {
                            append_openai_assistant_tool_turn(&mut messages, &round.assistant);
                            append_openai_tool_results(&mut messages, &round.results);
                        }
                    }
                    crate::ai::chat::TimelineSegment::AgentStage { .. } => {}
                }
            }
        } else if let Some(message) = history_turn_to_chat_message(turn, allow_image_parts) {
            messages.push(message);
        }
    }
    // Turn-boundary directives go directly BEFORE `user_content`
    // (`model_output → system_input → user_input`) so the prefix up through
    // `user_content` never shifts across tool-call rounds and matches Gemini
    // Interactions API's `system_input` ordering rule.
    let pre_user = request.pre_user_directives();
    if !pre_user.is_empty() {
        if echo {
            if let Some(reminder) = request.pre_user_reminder_text() {
                messages.push(json!({ "role": "user", "content": reminder }));
            }
        } else {
            for directive in pre_user {
                let text = directive.content.trim();
                if !text.is_empty() {
                    let role = if directive.prefer_system_role {
                        "system"
                    } else {
                        "user"
                    };
                    messages.push(json!({ "role": role, "content": text }));
                }
            }
        }
    }
    messages.push(json!({ "role": "user", "content": user_content }));

    for round in &request.tool_chain {
        append_openai_assistant_tool_turn(&mut messages, &round.assistant);
        append_openai_tool_results(&mut messages, &round.results);
    }
    if let Some(pending) = &request.pending_assistant_turn {
        append_openai_assistant_tool_turn(&mut messages, pending);
    }
    append_openai_tool_results(&mut messages, &request.tool_results);
    // In-loop directives (after `role: "tool"` / `function_result`) MUST be
    // emitted as `<system-reminder>` user messages — never `role: "system"` —
    // to preserve prefix caching and avoid Gemini Interactions 400 errors.
    if let Some(reminder) = request.in_loop_reminder_text() {
        messages.push(json!({ "role": "user", "content": reminder }));
    }
    if let Some(snap) = request.todo_snapshot_text() {
        messages.push(json!({ "role": "user", "content": snap }));
    }

    if echo {
        fold_system_into_first_user(&mut messages, sys);
    }

    let mut body = json!({
        "model": request.model,
        "messages": messages,
    });

    let map = body.as_object_mut().unwrap();
    request.parameters.apply_model_params(map);
    request
        .parameters
        .apply_thinking_params(map, &request.provider.endpoint);
    if echo {
        // Echo requires `persona` on every request; an explicit custom
        // parameter of the same name still takes precedence.
        if let Some(persona) = request.parameters.model.resolved_persona() {
            map.entry("persona").or_insert(Value::String(persona));
        }
    }
    if is_openrouter_endpoint(&request.provider.endpoint) && openrouter_wants_image_output(request)
    {
        if let Some(image_config) = request.parameters.image_config() {
            map.insert("image_config".into(), image_config);
        }
    }
    apply_openrouter_provider_routing(map, request);

    // Surface available tools to the model. Image-generation flows
    // leave `tools` empty so the field is omitted.
    if !request.tools.is_empty() {
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": crate::ai::chat::with_declared_property_order(&t.schema),
                    }
                })
            })
            .collect();
        map.insert("tools".into(), Value::Array(tools));
    }

    body
}

/// Echo (`echo.fulcrum.inc`) only accepts user / assistant turns.
pub(crate) fn is_echo_endpoint(endpoint: &str) -> bool {
    endpoint
        .trim()
        .to_ascii_lowercase()
        .contains("echo.fulcrum.inc")
}

/// Prepend `system` to the first user message (creating one if the
/// conversation has none) so that no `system` role is ever sent.
pub(crate) fn fold_system_into_first_user(messages: &mut Vec<Value>, system: &str) {
    let system = system.trim();
    if system.is_empty() {
        return;
    }
    // Defensive: drop any stray system-role message and keep its text.
    let mut extra: Vec<String> = Vec::new();
    messages.retain(|m| {
        if m.get("role").and_then(Value::as_str) == Some("system") {
            if let Some(s) = m.get("content").and_then(Value::as_str) {
                extra.push(s.to_string());
            }
            false
        } else {
            true
        }
    });
    let mut prefix = system.to_string();
    for s in extra {
        prefix.push_str("\n\n");
        prefix.push_str(&s);
    }

    let Some(first_user) = messages
        .iter_mut()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
    else {
        messages.insert(0, json!({ "role": "user", "content": prefix }));
        return;
    };
    match first_user.get_mut("content") {
        Some(Value::String(s)) => {
            *s = if s.trim().is_empty() {
                prefix
            } else {
                format!("{prefix}\n\n{s}")
            };
        }
        Some(Value::Array(parts)) => {
            parts.insert(0, json!({ "type": "text", "text": prefix }));
        }
        _ => {
            first_user["content"] = Value::String(prefix);
        }
    }
}

pub(crate) fn append_openai_assistant_text_turn(
    messages: &mut Vec<Value>,
    text: &str,
    thinking_content: Option<&str>,
) {
    let t = text.trim();
    let thinking = thinking_content.map(str::trim).filter(|s| !s.is_empty());
    if t.is_empty() && thinking.is_none() {
        return;
    }
    let mut msg = json!({ "role": "assistant" });
    let m = msg.as_object_mut().unwrap();
    // DeepSeek rejects assistant messages where `content` is null/absent and
    // `tool_calls` is also absent ("content or tool_calls must be set").
    // Thinking-only turns therefore use an empty string, not null.
    m.insert("content".into(), Value::String(t.to_string()));
    if let Some(thinking) = thinking {
        m.insert("reasoning_content".into(), json!(thinking));
    }
    messages.push(msg);
}

pub(crate) fn append_openai_assistant_tool_turn(
    messages: &mut Vec<Value>,
    pending: &PendingAssistantTurn,
) {
    let raw_text = pending.text.as_deref().unwrap_or("");
    // Coerce whitespace-only text to "" so DeepSeek sees content as set;
    // keep non-empty text verbatim (do not trim meaningful content).
    let content = if raw_text.trim().is_empty() {
        String::new()
    } else {
        raw_text.to_string()
    };
    let thinking = pending
        .thinking_content
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if content.is_empty() && pending.tool_calls.is_empty() && thinking.is_none() {
        return;
    }
    let tool_calls: Vec<Value> = pending
        .tool_calls
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "type": "function",
                "function": {
                    "name": c.name,
                    "arguments": serde_json::to_string(&c.arguments).unwrap_or_else(|_| "{}".into()),
                }
            })
        })
        .collect();
    let mut msg = json!({ "role": "assistant" });
    let m = msg.as_object_mut().unwrap();
    // Prefer "" over null for empty content: DeepSeek treats null content
    // without tool_calls as unset; empty string satisfies its validator and
    // remains accepted by OpenAI-compatible endpoints with tool_calls.
    m.insert("content".into(), Value::String(content));
    if !tool_calls.is_empty() {
        m.insert("tool_calls".into(), Value::Array(tool_calls));
    }
    if let Some(t) = thinking {
        m.insert("reasoning_content".into(), json!(t));
    }
    messages.push(msg);
}

pub(crate) fn append_openai_tool_results(
    messages: &mut Vec<Value>,
    tool_results: &[ToolResultMessage],
) {
    for tr in tool_results {
        let content = match &tr.content {
            Value::String(s) => Value::String(s.clone()),
            other => Value::String(other.to_string()),
        };
        messages.push(json!({
            "role": "tool",
            "tool_call_id": tr.tool_call_id,
            "content": content,
        }));
    }
}

pub(crate) fn chat_content(
    text: &str,
    attachments: &[AttachmentBytes],
    allow_image_parts: bool,
    include_empty_text: bool,
) -> Value {
    if attachments.is_empty() || !allow_image_parts {
        return Value::String(text.to_string());
    }

    let mut arr: Vec<Value> = Vec::with_capacity(attachments.len() + 1);
    if include_empty_text || !text.trim().is_empty() {
        arr.push(json!({"type":"text","text":text}));
    }
    for attachment in attachments {
        arr.push(json!({
            "type":"image_url",
            "image_url": { "url": data_url(attachment) }
        }));
    }
    Value::Array(arr)
}

pub(crate) fn history_turn_to_chat_message(
    turn: &HistoryTurn,
    allow_image_parts: bool,
) -> Option<Value> {
    let role = turn.role.trim();
    if role.is_empty() {
        return None;
    }

    let text = turn
        .text
        .as_deref()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let role_allows_images = role == "user";
    let content = chat_content(
        &text,
        if role_allows_images {
            &turn.images
        } else {
            &[]
        },
        allow_image_parts,
        false,
    );
    // DeepSeek (and compatible providers) require `reasoning_content` to be
    // echoed back in assistant history turns when the original response
    // included it; omitting it causes a 400 error.
    let thinking = if role == "assistant" {
        turn.thinking_content
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    // An assistant turn that was interrupted mid-tool-loop has reasoning but no
    // prose reply. Dropping it for want of visible text is how a stopped turn
    // disappeared from the next request entirely; `content: ""` is the same
    // shape `append_openai_assistant_text_turn` uses for thinking-only turns.
    if matches!(&content, Value::String(s) if s.trim().is_empty()) && thinking.is_none() {
        return None;
    }

    let mut msg = json!({ "role": role, "content": content });
    if let Some(thinking) = thinking {
        msg.as_object_mut()
            .unwrap()
            .insert("reasoning_content".into(), json!(thinking));
    }
    Some(msg)
}
