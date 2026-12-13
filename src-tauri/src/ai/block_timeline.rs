//! Reconstruct an ordered timeline from persisted assistant `blocks`
//! (shared by LLM history replay and, potentially, frontend rendering).
//!
//! Our persisted block schema differs slightly from a call/response
//! stream: a tool's result is merged back INTO its `tool_use` block
//! (`output` + `status`/`is_error`) rather than stored as a separate
//! `tool_result` block. This module folds those blocks into
//! [`TimelineSegment`]s: consecutive `tool_use` blocks collapse into one
//! [`TimelineSegment::ToolRound`]; `text` blocks become
//! [`TimelineSegment::Text`]; `agent_stage` markers become
//! [`TimelineSegment::AgentStage`].
//!
//! Thinking blocks attach to the following ToolRound or Text segment so
//! providers can echo `reasoning_content` on history replay (DeepSeek
//! tool turns / Kimi preserved thinking).

use serde_json::{json, Value};

use crate::ai::chat::{TimelineSegment, TimelineToolCall, TimelineToolResult};
use crate::ai::stream_split::strip_leaked_host_tool_log;

fn take_thinking(pending: &mut Option<String>) -> Option<String> {
    pending
        .take()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn append_thinking(pending: &mut Option<String>, chunk: &str) {
    let trimmed = chunk.trim();
    if trimmed.is_empty() {
        return;
    }
    match pending {
        Some(existing) => {
            if !existing.is_empty() {
                existing.push('\n');
            }
            existing.push_str(trimmed);
        }
        None => *pending = Some(trimmed.to_string()),
    }
}

pub fn restore_timeline_from_blocks(blocks: &[Value]) -> Vec<TimelineSegment> {
    let mut segments: Vec<TimelineSegment> = Vec::new();
    let mut pending_prefix: Option<String> = None;
    let mut pending_thinking: Option<String> = None;
    let mut batch_calls: Vec<TimelineToolCall> = Vec::new();
    let mut batch_results: Vec<TimelineToolResult> = Vec::new();

    let flush_tool_batch =
        |segments: &mut Vec<TimelineSegment>,
         pending_prefix: &mut Option<String>,
         pending_thinking: &mut Option<String>,
         batch_calls: &mut Vec<TimelineToolCall>,
         batch_results: &mut Vec<TimelineToolResult>| {
            if batch_calls.is_empty() {
                return;
            }
            segments.push(TimelineSegment::ToolRound {
                assistant_text: pending_prefix.take(),
                thinking_content: take_thinking(pending_thinking),
                calls: std::mem::take(batch_calls),
                results: std::mem::take(batch_results),
            });
        };

    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("goal_iteration") | Some("retry") => {
                flush_tool_batch(
                    &mut segments,
                    &mut pending_prefix,
                    &mut pending_thinking,
                    &mut batch_calls,
                    &mut batch_results,
                );
            }
            Some("agent_stage") => {
                flush_tool_batch(
                    &mut segments,
                    &mut pending_prefix,
                    &mut pending_thinking,
                    &mut batch_calls,
                    &mut batch_results,
                );
                let agent_type = block
                    .get("agent_type")
                    .or_else(|| block.get("agentType"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let index = block.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
                segments.push(TimelineSegment::AgentStage { agent_type, index });
            }
            Some("thinking") => {
                // A new thinking chunk after an open tool batch starts the
                // next model sub-turn — flush the batch with the prior
                // thinking first.
                if !batch_calls.is_empty() {
                    flush_tool_batch(
                        &mut segments,
                        &mut pending_prefix,
                        &mut pending_thinking,
                        &mut batch_calls,
                        &mut batch_results,
                    );
                }
                let content = block
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                append_thinking(&mut pending_thinking, content);
            }
            Some("text") => {
                let text = block
                    .get("content")
                    .or_else(|| block.get("text"))
                    .and_then(Value::as_str)
                    .map(strip_leaked_host_tool_log)
                    .unwrap_or_default();
                if text.trim().is_empty() {
                    continue;
                }
                flush_tool_batch(
                    &mut segments,
                    &mut pending_prefix,
                    &mut pending_thinking,
                    &mut batch_calls,
                    &mut batch_results,
                );
                // Hold as prefix for a following tool batch; if none
                // follows, the epilogue emits a Text segment (with any
                // pending thinking still attached).
                pending_prefix = Some(text);
            }
            Some("tool_use") => {
                let id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if id.is_empty() {
                    continue;
                }
                let thought_signature = block
                    .get("thoughtSignature")
                    .or_else(|| block.get("thought_signature"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                // Gemini 3/4 attaches a `thoughtSignature` only to the first
                // functionCall of each model step; parallel follow-ups in the
                // same step omit it. Seeing a second tool_use with its own
                // signature therefore marks a new round even when no thinking
                // block appeared in between.
                if thought_signature.is_some()
                    && !batch_calls.is_empty()
                    && batch_calls
                        .first()
                        .is_some_and(|c| c.thought_signature.is_some())
                {
                    flush_tool_batch(
                        &mut segments,
                        &mut pending_prefix,
                        &mut pending_thinking,
                        &mut batch_calls,
                        &mut batch_results,
                    );
                }
                batch_calls.push(TimelineToolCall {
                    id: id.clone(),
                    name: block
                        .get("tool")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_string(),
                    arguments: block.get("input").cloned().unwrap_or_else(|| json!({})),
                    thought_signature,
                });
                // Our schema merges the result back into the tool_use block,
                // so read `output`/`is_error` directly. A separate
                // `tool_result` block (legacy / other producers) is used as
                // a fallback if `output` is absent.
                let inline_output = block.get("output").cloned();
                let inline_error = block.get("is_error").and_then(Value::as_bool);
                if let Some(output) = inline_output {
                    batch_results.push(TimelineToolResult {
                        tool_call_id: id,
                        content: output,
                        is_error: inline_error.unwrap_or(false),
                    });
                } else if let Some(result_block) = blocks.iter().find(|b| {
                    b.get("type").and_then(Value::as_str) == Some("tool_result")
                        && b.get("id").and_then(Value::as_str) == Some(id.as_str())
                }) {
                    batch_results.push(TimelineToolResult {
                        tool_call_id: id,
                        content: result_block.get("output").cloned().unwrap_or(Value::Null),
                        is_error: result_block
                            .get("is_error")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    });
                } else {
                    // A call with no recorded output means the turn died before
                    // the tool reported back (cancel, crash, provider error).
                    // The protocol still needs a result for every call id, but
                    // it has to read as a failure — handing the model a
                    // successful-looking placeholder makes it move on as if the
                    // work were done.
                    batch_results.push(TimelineToolResult {
                        tool_call_id: id,
                        content: Value::String(
                            "（该工具调用未完成，没有结果记录；如仍有需要请重新调用）".into(),
                        ),
                        is_error: true,
                    });
                }
            }
            Some("tool_result") => {}
            _ => {}
        }
    }

    flush_tool_batch(
        &mut segments,
        &mut pending_prefix,
        &mut pending_thinking,
        &mut batch_calls,
        &mut batch_results,
    );
    if let Some(text) = pending_prefix.take() {
        let text = strip_leaked_host_tool_log(&text);
        if !text.trim().is_empty() || pending_thinking.is_some() {
            segments.push(TimelineSegment::Text {
                text,
                thinking_content: take_thinking(&mut pending_thinking),
            });
        }
    } else if let Some(thinking) = take_thinking(&mut pending_thinking) {
        segments.push(TimelineSegment::Text {
            text: String::new(),
            thinking_content: Some(thinking),
        });
    }
    segments
}

/// The user-visible reply for a persisted assistant turn: the last
/// `Text` segment of the timeline, cleaned of any leaked host tool log.
pub fn timeline_summary_text(segments: &[TimelineSegment]) -> String {
    segments
        .iter()
        .rev()
        .find_map(|s| match s {
            TimelineSegment::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .map(strip_leaked_host_tool_log)
        .unwrap_or_default()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_prefix_tools_then_summary() {
        let blocks = vec![
            json!({"type":"text","content":"先查目录"}),
            json!({"type":"tool_use","id":"c1","tool":"Read","input":{},"output":{},"status":"success"}),
            json!({"type":"text","content":"已完成"}),
        ];
        let segs = restore_timeline_from_blocks(&blocks);
        assert_eq!(segs.len(), 2);
        assert!(matches!(&segs[0], TimelineSegment::ToolRound { .. }));
        assert!(matches!(&segs[1], TimelineSegment::Text { .. }));
        match &segs[0] {
            TimelineSegment::ToolRound {
                assistant_text,
                thinking_content,
                ..
            } => {
                assert_eq!(assistant_text.as_deref(), Some("先查目录"));
                assert!(thinking_content.is_none());
            }
            _ => panic!("expected ToolRound"),
        }
    }

    #[test]
    fn call_without_a_recorded_result_replays_as_a_failure() {
        let blocks =
            vec![json!({"type":"tool_use","id":"c1","tool":"Edit","input":{"path":"a.md"}})];
        let segs = restore_timeline_from_blocks(&blocks);
        match &segs[0] {
            TimelineSegment::ToolRound { results, .. } => {
                assert_eq!(results.len(), 1);
                assert!(
                    results[0].is_error,
                    "an interrupted call must not replay as a success"
                );
            }
            _ => panic!("expected ToolRound"),
        }
    }

    #[test]
    fn tool_use_result_merged_inline() {
        let blocks = vec![
            json!({"type":"tool_use","id":"c1","tool":"Edit","input":{"path":"a.md"},"output":"ok","status":"success"}),
        ];
        let segs = restore_timeline_from_blocks(&blocks);
        assert_eq!(segs.len(), 1);
        match &segs[0] {
            TimelineSegment::ToolRound { calls, results, .. } => {
                assert_eq!(calls.len(), 1);
                assert_eq!(results.len(), 1);
                assert_eq!(results[0].content, json!("ok"));
                assert!(!results[0].is_error);
            }
            _ => panic!("expected ToolRound"),
        }
    }

    #[test]
    fn thought_signature_round_trips_through_timeline() {
        let blocks = vec![json!({
            "type":"tool_use",
            "id":"c1",
            "tool":"Read",
            "input":{"path":"a.md"},
            "output":"ok",
            "status":"success",
            "thoughtSignature":"sig-from-block"
        })];
        let segs = restore_timeline_from_blocks(&blocks);
        match &segs[0] {
            TimelineSegment::ToolRound { calls, .. } => {
                assert_eq!(
                    calls[0].thought_signature.as_deref(),
                    Some("sig-from-block")
                );
                let round = segs[0].to_tool_round().unwrap();
                assert_eq!(
                    round.assistant.tool_calls[0].thought_signature.as_deref(),
                    Some("sig-from-block")
                );
            }
            _ => panic!("expected ToolRound"),
        }
    }

    #[test]
    fn agent_stage_splits_and_is_preserved() {
        let blocks = vec![
            json!({"type":"agent_stage","agent_type":"general-purpose","name":"general-purpose","index":0}),
            json!({"type":"text","content":"正文"}),
        ];
        let segs = restore_timeline_from_blocks(&blocks);
        assert_eq!(segs.len(), 2);
        assert!(matches!(&segs[0], TimelineSegment::AgentStage { .. }));
    }

    #[test]
    fn summary_takes_last_text() {
        let segs = vec![
            TimelineSegment::Text {
                text: "第一段".into(),
                thinking_content: None,
            },
            TimelineSegment::Text {
                text: "最终答复".into(),
                thinking_content: None,
            },
        ];
        assert_eq!(timeline_summary_text(&segs), "最终答复");
    }

    #[test]
    fn thinking_attaches_to_tool_round_and_final_text() {
        let blocks = vec![
            json!({"type":"thinking","content":"先读文件"}),
            json!({"type":"tool_use","id":"c1","tool":"Read","input":{},"output":"ok","status":"success"}),
            json!({"type":"thinking","content":"再总结"}),
            json!({"type":"text","content":"完成了"}),
        ];
        let segs = restore_timeline_from_blocks(&blocks);
        assert_eq!(segs.len(), 2);
        match &segs[0] {
            TimelineSegment::ToolRound {
                thinking_content,
                assistant_text,
                ..
            } => {
                assert_eq!(thinking_content.as_deref(), Some("先读文件"));
                assert!(assistant_text.is_none());
            }
            _ => panic!("expected ToolRound"),
        }
        match &segs[1] {
            TimelineSegment::Text {
                text,
                thinking_content,
            } => {
                assert_eq!(text, "完成了");
                assert_eq!(thinking_content.as_deref(), Some("再总结"));
            }
            _ => panic!("expected Text"),
        }
    }

    #[test]
    fn trailing_thinking_only_becomes_text_segment() {
        let blocks = vec![json!({"type":"thinking","content":"只思考"})];
        let segs = restore_timeline_from_blocks(&blocks);
        assert_eq!(segs.len(), 1);
        match &segs[0] {
            TimelineSegment::Text {
                text,
                thinking_content,
            } => {
                assert!(text.is_empty());
                assert_eq!(thinking_content.as_deref(), Some("只思考"));
            }
            _ => panic!("expected Text"),
        }
    }
}
