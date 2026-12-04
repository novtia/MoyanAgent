//! Per-run completion signal tool for `/goal` autonomous iteration mode.
//!
//! Dynamically injected into the worker `ToolPool` only during `/goal` runs —
//! never registered in the global tool pool so regular turns never see it.
//! When the model invokes `GoalComplete`, the shared completion flag flips to
//! `true` and the outer goal loop exits cleanly once the current turn finishes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;

use crate::ai::agent::tools::{Tool, ToolFuture, ToolInvocation, ToolResult, ToolSpec};

pub const TOOL_NAME: &str = "GoalComplete";

#[derive(Clone)]
pub struct GoalCompleteTool {
    spec: ToolSpec,
    completed: Arc<AtomicBool>,
    summary: Arc<Mutex<Option<String>>>,
}

impl Default for GoalCompleteTool {
    fn default() -> Self {
        Self::new()
    }
}

impl GoalCompleteTool {
    pub fn new() -> Self {
        Self {
            spec: ToolSpec {
                name: TOOL_NAME.to_string(),
                description: "\
Signal that the `/goal` objective has been completely achieved and verified. \
Call this tool ONLY when all requirements of the user's goal are thoroughly \
fulfilled and no further iteration is needed. After calling this tool, write a \
concise final summary for the user."
                    .to_string(),
                schema: json!({
                    "type": "object",
                    "properties": {
                        "summary": {
                            "type": "string",
                            "description": "Brief summary of what was accomplished and verified."
                        }
                    },
                    "additionalProperties": false
                }),
                read_only: true,
                concurrency_safe: true,
            },
            completed: Arc::new(AtomicBool::new(false)),
            summary: Arc::new(Mutex::new(None)),
        }
    }

    pub fn is_completed(&self) -> bool {
        self.completed.load(Ordering::SeqCst)
    }

    pub fn summary(&self) -> Option<String> {
        self.summary.lock().ok().and_then(|g| g.clone())
    }
}

impl Tool for GoalCompleteTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute<'a>(&'a self, invocation: ToolInvocation<'a>) -> ToolFuture<'a> {
        let completed = self.completed.clone();
        let summary_slot = self.summary.clone();
        Box::pin(async move {
            let summary = invocation
                .input
                .get("summary")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            completed.store(true, Ordering::SeqCst);
            if let Some(ref s) = summary {
                if let Ok(mut guard) = summary_slot.lock() {
                    *guard = Some(s.clone());
                }
            }
            Ok(ToolResult::ok(json!({
                "status": "completed",
                "summary": summary.unwrap_or_default(),
                "message": "Goal marked as complete. Provide your final response to the user."
            })))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::agent::core::context::ToolUseContext;
    use crate::ai::agent::types::{AgentId, MessageId};

    #[tokio::test]
    async fn marks_goal_complete_and_records_summary() {
        let tool = GoalCompleteTool::new();
        assert!(!tool.is_completed());
        assert!(tool.summary().is_none());

        let (ctx, _abort) = ToolUseContext::builder(AgentId::new(), std::path::PathBuf::new()).build();
        let inv = ToolInvocation {
            id: MessageId::new(),
            input: json!({ "summary": "All chapters refined and verified." }),
            context: &ctx,
        };
        let res = tool.execute(inv).await.expect("tool execute ok");
        assert!(!res.is_error);
        assert!(tool.is_completed());
        assert_eq!(
            tool.summary().as_deref(),
            Some("All chapters refined and verified.")
        );
    }
}
