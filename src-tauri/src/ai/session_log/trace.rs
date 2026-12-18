//! Bidirectional adapters between the v2 [`SessionLogDocument`] and the flat
//! [`SessionLogEntry`] representation used by the frontend Trace Panel and
//! legacy v1 log files.

use std::collections::HashSet;

use serde_json::{json, Map, Value};

use super::dedup::{apply_config_patch, diff_config, effective_config, intern_context, parse_settings_into_config, sanitize_tool_value};
use super::schema::{
    ErrorRecord, RoundRecord, SessionConfig, SessionLogDocument, SessionLogEntry, StepRecord,
    ToolCallRecord, UsageRecord, UserInputRecord, KIND_ASSISTANT_TURN, KIND_CONTEXT, KIND_ERROR,
    KIND_SETTINGS, KIND_TOOL_CALL, KIND_TURN_SUMMARY, KIND_USER_MESSAGE,
};

/// Project a v2 [`SessionLogDocument`] into flat [`SessionLogEntry`] items for
/// the frontend Trace Panel. Deduplicated blobs are resolved on demand and
/// unchanged settings/contexts are not repeated across rounds.
pub fn document_to_trace_entries(doc: &SessionLogDocument) -> Vec<SessionLogEntry> {
    let mut out = Vec::new();
    let mut current_cfg = doc.config.clone().unwrap_or_default();
    let mut seen_contexts = HashSet::<String>::new();

    for (round_pos, round) in doc.rounds.iter().enumerate() {
        let corr = round.correlation_id.clone();

        // Emit settings on the first round (if config exists) or when settings changed.
        let prompt_changed = round
            .config_changes
            .as_ref()
            .is_some_and(|p| p.contains_key("system_prompt_ref"));

        if let Some(ref patch) = round.config_changes {
            apply_config_patch(&mut current_cfg, patch);
        }

        let should_emit_settings =
            (round_pos == 0 && doc.config.is_some()) || round.config_changes.is_some();

        if should_emit_settings {
            let include_prompt = round_pos == 0 || prompt_changed;
            let data = build_settings_trace_data(doc, &current_cfg, round, include_prompt);
            out.push(SessionLogEntry {
                id: format!("r{}:settings", round.index),
                ts: round.ts,
                kind: KIND_SETTINGS.to_string(),
                session_id: doc.session_id.clone(),
                correlation_id: corr.clone(),
                message_id: None,
                agent_id: None,
                agent_type: current_cfg.agent_type.clone(),
                turn_index: None,
                tool_name: None,
                started_at: Some(round.ts),
                duration_ms: None,
                data,
            });
        }

        // Emit each unique context blob the first time it enters the session.
        for (ctx_idx, ctx_ref) in round.context_refs.iter().enumerate() {
            if !seen_contexts.insert(ctx_ref.clone()) {
                continue;
            }
            let Some(blob) = doc.blobs.get(ctx_ref) else {
                continue;
            };
            let mut data = Map::new();
            if let Some(ref src) = blob.source {
                data.insert("source".into(), Value::String(src.clone()));
            }
            if let Some(ref label) = blob.label {
                data.insert("label".into(), Value::String(label.clone()));
            }
            data.insert("content".into(), Value::String(blob.content.clone()));
            if blob.truncated {
                data.insert("truncated".into(), Value::Bool(true));
            }
            out.push(SessionLogEntry {
                id: format!("r{}:ctx:{ctx_idx}", round.index),
                ts: round.ts,
                kind: KIND_CONTEXT.to_string(),
                session_id: doc.session_id.clone(),
                correlation_id: corr.clone(),
                message_id: None,
                agent_id: None,
                agent_type: current_cfg.agent_type.clone(),
                turn_index: None,
                tool_name: None,
                started_at: Some(round.ts),
                duration_ms: None,
                data: Value::Object(data),
            });
        }

        // User message.
        if let Some(ref user) = round.user {
            let mut data = json!({ "text": user.text });
            if !user.attachments.is_empty() {
                data["attachments"] = Value::Array(user.attachments.clone());
            }
            out.push(SessionLogEntry {
                id: format!("r{}:user", round.index),
                ts: round.ts,
                kind: KIND_USER_MESSAGE.to_string(),
                session_id: doc.session_id.clone(),
                correlation_id: corr.clone(),
                message_id: None,
                agent_id: None,
                agent_type: current_cfg.agent_type.clone(),
                turn_index: None,
                tool_name: None,
                started_at: Some(round.ts),
                duration_ms: None,
                data,
            });
        }

        // LLM steps and nested tool calls.
        for (step_idx, step) in round.steps.iter().enumerate() {
            let model = step
                .model
                .as_deref()
                .or(current_cfg.model.as_deref())
                .unwrap_or("");
            let provider = step
                .provider
                .as_deref()
                .or(current_cfg.provider.as_deref())
                .unwrap_or("");
            let agent_type = step
                .agent_type
                .clone()
                .or_else(|| current_cfg.agent_type.clone());

            let mut data = Map::new();
            if !model.is_empty() {
                data.insert("model".into(), Value::String(model.to_string()));
            }
            if !provider.is_empty() {
                data.insert("provider".into(), Value::String(provider.to_string()));
            }
            if let Some(ref usage) = step.usage {
                data.insert("usage".into(), serde_json::to_value(usage).unwrap_or(Value::Null));
            }
            if let Some(ref text) = step.text {
                data.insert("text".into(), Value::String(text.clone()));
            }
            if let Some(ref thinking) = step.thinking {
                data.insert("thinking".into(), Value::String(thinking.clone()));
            }
            let tool_names: Vec<Value> = if !step.tools.is_empty() {
                step.tools.iter().map(|t| Value::String(t.name.clone())).collect()
            } else {
                step.requested_tools.iter().map(|n| Value::String(n.clone())).collect()
            };
            if !tool_names.is_empty() {
                data.insert("tool_calls".into(), Value::Array(tool_names));
            }
            if !step.images.is_empty() {
                data.insert("images".into(), json!(step.images));
            }
            if !step.videos.is_empty() {
                data.insert("videos".into(), json!(step.videos));
            }

            out.push(SessionLogEntry {
                id: format!("r{}:s{step_idx}", round.index),
                ts: step.started_at + step.duration_ms,
                kind: KIND_ASSISTANT_TURN.to_string(),
                session_id: doc.session_id.clone(),
                correlation_id: corr.clone(),
                message_id: None,
                agent_id: step.agent_id.clone(),
                agent_type: agent_type.clone(),
                turn_index: Some(step.turn as i64),
                tool_name: None,
                started_at: Some(step.started_at),
                duration_ms: Some(step.duration_ms),
                data: Value::Object(data),
            });

            for (tool_idx, tool) in step.tools.iter().enumerate() {
                let mut tdata = Map::new();
                tdata.insert("input".into(), tool.input.clone());
                tdata.insert("output".into(), tool.output.clone());
                if tool.truncated {
                    tdata.insert("truncated".into(), Value::Bool(true));
                }
                if tool.is_error {
                    tdata.insert("is_error".into(), Value::Bool(true));
                }
                out.push(SessionLogEntry {
                    id: format!("r{}:s{step_idx}:t{tool_idx}", round.index),
                    ts: tool.started_at + tool.duration_ms,
                    kind: KIND_TOOL_CALL.to_string(),
                    session_id: doc.session_id.clone(),
                    correlation_id: corr.clone(),
                    message_id: None,
                    agent_id: step.agent_id.clone(),
                    agent_type: agent_type.clone(),
                    turn_index: Some(step.turn as i64),
                    tool_name: Some(tool.name.clone()),
                    started_at: Some(tool.started_at),
                    duration_ms: Some(tool.duration_ms),
                    data: Value::Object(tdata),
                });
            }
        }

        // Errors.
        for (err_idx, err) in round.errors.iter().enumerate() {
            out.push(SessionLogEntry {
                id: format!("r{}:err:{err_idx}", round.index),
                ts: err.ts,
                kind: KIND_ERROR.to_string(),
                session_id: doc.session_id.clone(),
                correlation_id: corr.clone(),
                message_id: None,
                agent_id: None,
                agent_type: current_cfg.agent_type.clone(),
                turn_index: None,
                tool_name: None,
                started_at: Some(err.ts),
                duration_ms: None,
                data: json!({ "message": err.message }),
            });
        }
    }

    out
}

fn build_settings_trace_data(
    doc: &SessionLogDocument,
    cfg: &SessionConfig,
    round: &RoundRecord,
    include_prompt: bool,
) -> Value {
    let mut map = Map::new();
    if let Some(ref model) = cfg.model {
        map.insert("model".into(), Value::String(model.clone()));
    }
    if let Some(ref provider) = cfg.provider {
        map.insert("provider".into(), Value::String(provider.clone()));
    }
    if let Some(ref agent_type) = cfg.agent_type {
        map.insert("agent_type".into(), Value::String(agent_type.clone()));
    }
    if let Some(te) = cfg.thinking_enabled {
        map.insert("thinking_enabled".into(), Value::Bool(te));
    }
    if let Some(ref effort) = cfg.thinking_effort {
        map.insert("thinking_effort".into(), Value::String(effort.clone()));
    }
    if round.regenerate {
        map.insert("regenerate".into(), Value::Bool(true));
    }
    if let Some(ref patch) = round.config_changes {
        map.insert("changes".into(), Value::Object(patch.clone()));
    }
    if include_prompt {
        if let Some(ref sp_ref) = cfg.system_prompt_ref {
            if let Some(blob) = doc.blobs.get(sp_ref) {
                map.insert("system_prompt".into(), Value::String(blob.content.clone()));
            }
        }
    }
    Value::Object(map)
}

/// Upgrade a legacy v1 flat `Vec<SessionLogEntry>` into a deduplicated v2
/// [`SessionLogDocument`].
pub fn upgrade_legacy_entries(
    session_id: &str,
    entries: Vec<SessionLogEntry>,
    now_iso: &str,
) -> SessionLogDocument {
    let mut doc = SessionLogDocument::new(session_id.to_string(), now_iso.to_string());
    if let Some(first) = entries.first() {
        doc.created_at = format_ms_iso(first.ts);
    }

    for entry in entries {
        let corr = entry.correlation_id.clone();
        let ts = entry.ts;
        let round_idx = ensure_round_index(&mut doc, corr.as_deref(), ts);

        match entry.kind.as_str() {
            KIND_SETTINGS => {
                let (cfg, regen) = parse_settings_into_config(&mut doc, entry.data);
                if regen {
                    doc.rounds[round_idx].regenerate = true;
                }
                if doc.config.is_none() {
                    doc.config = Some(cfg);
                } else {
                    let prev = effective_config(&doc, Some(round_idx));
                    doc.rounds[round_idx].config_changes = diff_config(&prev, &cfg);
                }
            }
            KIND_CONTEXT => {
                let source = entry.data.get("source").and_then(Value::as_str).unwrap_or("");
                let label = entry.data.get("label").and_then(Value::as_str).unwrap_or("");
                let content = entry.data.get("content").and_then(Value::as_str).unwrap_or("");
                if !content.trim().is_empty() {
                    let key = intern_context(&mut doc, source, label, content);
                    let refs = &mut doc.rounds[round_idx].context_refs;
                    if !refs.contains(&key) {
                        refs.push(key);
                    }
                }
            }
            KIND_USER_MESSAGE => {
                let text = entry
                    .data
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let attachments = entry
                    .data
                    .get("attachments")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                doc.rounds[round_idx].user = Some(UserInputRecord { text, attachments });
            }
            KIND_ASSISTANT_TURN => {
                let eff = effective_config(&doc, Some(round_idx + 1));
                let model = entry.data.get("model").and_then(Value::as_str).map(str::to_string);
                let provider = entry.data.get("provider").and_then(Value::as_str).map(str::to_string);
                let usage = entry
                    .data
                    .get("usage")
                    .and_then(|v| serde_json::from_value::<UsageRecord>(v.clone()).ok())
                    .filter(|u| !u.is_empty());
                let text = entry
                    .data
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let thinking = entry
                    .data
                    .get("thinking")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let requested_tools = entry
                    .data
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let images = extract_string_array(entry.data.get("images"));
                let videos = extract_string_array(entry.data.get("videos"));

                let step = StepRecord {
                    turn: entry.turn_index.unwrap_or(1).max(1) as u32,
                    started_at: entry.started_at.unwrap_or(ts),
                    duration_ms: entry.duration_ms.unwrap_or(0).max(0),
                    model: model.filter(|m| eff.model.as_deref() != Some(m.as_str())),
                    provider: provider.filter(|p| eff.provider.as_deref() != Some(p.as_str())),
                    agent_id: entry.agent_id,
                    agent_type: entry
                        .agent_type
                        .filter(|a| eff.agent_type.as_deref() != Some(a.as_str())),
                    usage,
                    thinking,
                    text,
                    images,
                    videos,
                    requested_tools,
                    tools: Vec::new(),
                };
                doc.rounds[round_idx].steps.push(step);
            }
            KIND_TOOL_CALL => {
                let raw_in = entry.data.get("input").cloned().unwrap_or(Value::Null);
                let raw_out = entry.data.get("output").cloned().unwrap_or(Value::Null);
                let (input, in_cut) = sanitize_tool_value(&raw_in);
                let (output, out_cut) = sanitize_tool_value(&raw_out);
                let prev_cut = entry
                    .data
                    .get("truncated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let is_error = entry
                    .data
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let tool = ToolCallRecord {
                    name: entry.tool_name.unwrap_or_else(|| "Tool".to_string()),
                    started_at: entry.started_at.unwrap_or(ts),
                    duration_ms: entry.duration_ms.unwrap_or(0).max(0),
                    input,
                    output,
                    is_error,
                    truncated: prev_cut || in_cut || out_cut,
                };
                let round = &mut doc.rounds[round_idx];
                if let Some(last_step) = round.steps.last_mut() {
                    last_step.requested_tools.clear();
                    last_step.tools.push(tool);
                } else {
                    round.steps.push(StepRecord {
                        turn: 1,
                        started_at: tool.started_at,
                        duration_ms: 0,
                        model: None,
                        provider: None,
                        agent_id: entry.agent_id,
                        agent_type: None,
                        usage: None,
                        thinking: None,
                        text: None,
                        images: Vec::new(),
                        videos: Vec::new(),
                        requested_tools: Vec::new(),
                        tools: vec![tool],
                    });
                }
            }
            KIND_TURN_SUMMARY => {
                let round = &mut doc.rounds[round_idx];
                if let Some(mid) = entry.message_id {
                    round.message_id = Some(mid);
                }
                if let Some(usage) = entry
                    .data
                    .get("usage")
                    .and_then(|v| serde_json::from_value::<UsageRecord>(v.clone()).ok())
                    .filter(|u| !u.is_empty())
                {
                    round.usage = Some(usage);
                }
                let elapsed = ts.saturating_sub(round.ts);
                if elapsed > 0 {
                    round.duration_ms = Some(elapsed);
                }
            }
            KIND_ERROR => {
                let msg = entry
                    .data
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_string();
                doc.rounds[round_idx].errors.push(ErrorRecord {
                    ts,
                    time: format_ms_iso(ts),
                    message: msg,
                });
            }
            _ => {}
        }
    }

    doc.updated_at = now_iso.to_string();
    doc.gc_blobs();
    doc.recompute_summary();
    doc
}

fn extract_string_array(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn ensure_round_index(
    doc: &mut SessionLogDocument,
    correlation_id: Option<&str>,
    ts: i64,
) -> usize {
    if let Some(cid) = correlation_id {
        if let Some(pos) = doc
            .rounds
            .iter()
            .rposition(|r| r.correlation_id.as_deref() == Some(cid))
        {
            return pos;
        }
    } else if !doc.rounds.is_empty() {
        return doc.rounds.len() - 1;
    }

    let index = doc.rounds.len() + 1;
    doc.rounds.push(RoundRecord {
        index,
        correlation_id: correlation_id.map(str::to_string),
        message_id: None,
        ts,
        time: format_ms_iso(ts),
        duration_ms: None,
        regenerate: false,
        config_changes: None,
        context_refs: Vec::new(),
        user: None,
        steps: Vec::new(),
        usage: None,
        errors: Vec::new(),
    });
    doc.rounds.len() - 1
}

/// Format an epoch-millisecond timestamp as a local RFC3339 string for human readability.
pub(crate) fn format_ms_iso(ts_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ts_ms)
        .map(|dt| dt.with_timezone(&chrono::Local).to_rfc3339_opts(chrono::SecondsFormat::Millis, false))
        .unwrap_or_else(|| ts_ms.to_string())
}
