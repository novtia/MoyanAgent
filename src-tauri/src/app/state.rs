use std::collections::HashMap;
use std::process::Child;
use std::sync::{Arc, Mutex};

use crate::ai::agent::core::context::AbortHandle;
use crate::ai::agent::{
    AgentRegistry, NotificationQueue, ProviderEngine, QueryEngine, RoleStateStore,
    StaticMcpRegistry, TaskStore, ToolPool,
};
use crate::ai::{session_log, token_log};
use crate::data::db::{self, DbPool};
use crate::error::AppResult;

pub struct AppState {
    pub pool: DbPool,
    /// Per-session abort controllers for in-flight `generate_image` runs.
    pub(crate) generation_abort: Mutex<HashMap<String, AbortHandle>>,
    /// Per-token abort controllers for in-flight reader rewrite runs.
    pub(crate) rewrite_aborts: Mutex<HashMap<String, AbortHandle>>,
    /// llama-server process spawned from settings. Dropped with the app.
    pub(crate) local_llama: LocalLlamaProcess,

    /// Agent subsystem services. Kept on `AppState` so that any Tauri
    /// command can register tasks, fan out notifications, or pick up a
    /// definition without walking the global registry every call.
    pub agent_registry: Arc<AgentRegistry>,
    pub task_store: Arc<TaskStore>,
    pub notifications: Arc<NotificationQueue>,
    #[allow(dead_code)]
    pub engine: Arc<ProviderEngine>,
    /// Full agent query loop (tool turns). Shared with [`AgentTool`].
    pub query_engine: Arc<dyn QueryEngine>,
    /// MCP registry snapshot used by `AgentTool` to gate sub-agents.
    pub mcp: Arc<StaticMcpRegistry>,
    /// Shared tool pool. Currently holds [`FileReadTool`]; further
    /// host-implemented tools register on top.
    pub tools: Arc<ToolPool>,
    /// Shared, project/session-scoped character state board mutated by the
    /// `RoleState` tool and snapshotted per assistant message.
    pub role_states: Arc<RoleStateStore>,
    /// AskUser human-in-the-loop wait table (tool + `answer_ask_user` command).
    pub prompt_registry: Arc<crate::ai::agent::tools::prompt_registry::PromptRegistry>,
    /// Token usage statistics recorder (SQLite only, for analytics/billing).
    pub token_stats: Arc<token_log::TokenStatsRecorder>,
    /// Session content logger (per-session JSON files, for debugging).
    pub session_logger: Arc<session_log::SessionLogger>,
    /// Root directory for `/NSFW` file-reading mode (`<root>/<session_id>/input.txt`).
    pub input_root: std::path::PathBuf,
}

impl AppState {
    pub(crate) fn conn(&self) -> AppResult<db::DbConn> {
        Ok(self.pool.get()?)
    }
}

/// Process this app launched. Killing it on drop stops the server when the
/// app exits. A server that was already listening is not stored here.
pub struct LocalLlamaProcess {
    pub child: Mutex<Option<Child>>,
    pub starting: Mutex<bool>,
}

impl Default for LocalLlamaProcess {
    fn default() -> Self {
        Self {
            child: Mutex::new(None),
            starting: Mutex::new(false),
        }
    }
}

impl Drop for LocalLlamaProcess {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.child.lock() {
            if let Some(mut child) = slot.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}
