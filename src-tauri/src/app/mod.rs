use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::ai::agent::exec::engine::ProviderQueryEngine;
use crate::ai::agent::tools::agent_tool::{AgentTool, ChatRequestFactory, SubagentSessionHost};
use crate::ai::agent::{
    self, AgentRegistry, ConsultRolesTool, FileReadTool, FileSnapshotStore, NotificationQueue,
    ProviderEngine, RoleStateStore, RoleStateTool, StaticMcpRegistry, TaskStore, ToolPool,
};
use crate::ai::{session_log, token_log};
use tauri::Manager;

use crate::data::{db, paths};

mod agents;
mod attachments;
mod backup;
mod clipboard;
mod dto;
mod generation;
mod history;
mod jev;
mod local_server;
mod media_cmds;
mod messages;
mod project_export;
mod project_fs;
mod project_io;
mod project_rules;
mod projects;
mod reader_compute;
mod reader_paths;
mod rewrite;
mod role_state;
mod sessions;
mod settings;
mod shell;
mod skills;
mod state;
mod subagent;
mod tokens;
mod transfer;

pub use state::AppState;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            let handle = app.handle();
            paths::init_user_roots(handle)?;
            let db_path = paths::db_path(handle)?;
            let pool = db::open_pool(&db_path)?;

            // Build the shared services first.
            let registry = Arc::new(AgentRegistry::with_builtins());
            let task_store = Arc::new(TaskStore::new());
            let mcp = Arc::new(StaticMcpRegistry::new());
            let provider_engine = Arc::new(ProviderEngine::new());

            // Pool starts with the built-in filesystem tools. Wrap in
            // `Arc` immediately so we can register `AgentTool` self-
            // referentially below.
            let tools: Arc<ToolPool> = Arc::new(ToolPool::new());
            // Snapshots land in SQLite as the tools write, so an interrupted
            // generation still leaves a rollback record behind.
            let file_snapshots = Arc::new(FileSnapshotStore::with_pool(Arc::new(pool.clone())));
            tools.register(FileReadTool::new().with_pool(Arc::new(pool.clone())));
            tools.register(crate::ai::agent::tools::list_files::ListFilesTool::new());
            tools.register(crate::ai::agent::tools::grep::GrepTool::new());
            tools.register(crate::ai::agent::tools::edit::FileWriteTool::new(
                file_snapshots.clone(),
            ));
            tools.register(
                crate::ai::agent::tools::edit::FileEditTool::new(file_snapshots.clone())
                    .with_pool(Arc::new(pool.clone())),
            );
            tools.register(
                crate::ai::agent::tools::create_doc::CreateDocTool::new(file_snapshots.clone())
                    .with_pool(Arc::new(pool.clone())),
            );
            tools.register(crate::ai::agent::tools::delete::DeleteTool::new(
                file_snapshots.clone(),
            ));
            tools.register(
                crate::ai::agent::tools::rename::RenameTool::new(file_snapshots.clone())
                    .with_pool(Arc::new(pool.clone())),
            );
            tools.register(
                crate::ai::agent::tools::split_doc::SplitDocTool::new(file_snapshots.clone())
                    .with_pool(Arc::new(pool.clone())),
            );
            tools.register(
                crate::ai::agent::tools::find_replace::FindReplaceTool::new(file_snapshots.clone())
                    .with_pool(Arc::new(pool.clone())),
            );
            tools.register(crate::ai::agent::tools::fix_tool_call::FixToolCallTool::new());
            let input_root = paths::agent_inputs_dir(handle)?;
            // Android/iOS has no usable programming shell (and is not PowerShell).
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            tools.register(crate::ai::agent::tools::bash::BashTool::new());
            tools.register_todo_list(crate::ai::agent::tools::todo::TodoListTool::new());
            let role_states = Arc::new(RoleStateStore::new());
            tools.register(RoleStateTool::new(role_states.clone()));
            let prompt_registry =
                Arc::new(crate::ai::agent::tools::prompt_registry::PromptRegistry::new());
            tools.register(crate::ai::agent::tools::ask_user::AskUserTool::new(
                prompt_registry.clone(),
            ));
            tools.register(crate::ai::agent::tools::web_search::WebSearchTool::new(
                Arc::new(pool.clone()),
            ));
            tools.register(crate::ai::agent::tools::web_fetch::WebFetchTool::new());
            tools.register(crate::ai::agent::tools::novelai::NovelAITool::new(
                Arc::new(pool.clone()),
                file_snapshots.clone(),
            ));

            // Build the agent-callable `Agent` tool. The chat factory
            // materialises a sub-agent `ChatRequest` from the current
            // settings and prepends `.moyan` project rules when present.
            let chat_factory: Arc<dyn ChatRequestFactory> =
                Arc::new(subagent::SettingsChatFactory::new(pool.clone()));
            // TRPG ConsultRoles needs the same factory + provider engine
            // (ProviderEngine is not on ToolUseContext).
            tools.register(ConsultRolesTool::new(
                provider_engine.clone(),
                role_states.clone(),
                chat_factory.clone(),
                registry.clone(),
                pool.clone(),
            ));
            // Plan-mode aware resolver over the real default-mode policy.
            //
            // Outer layer: in Plan-mode every write tool and `Bash` itself is
            // denied at the executor before the tool runs.
            // Inner layer: in the interactive modes, in-project writes are
            // allowed (that is the app's purpose, and every mutation is
            // snapshotted for rollback), while shell commands that the
            // snapshot system provably cannot undo are refused.
            let permission_resolver: Arc<dyn agent::PermissionResolver> =
                Arc::new(crate::ai::agent::core::permission::PlanModeResolver::new(
                    crate::ai::agent::core::permission::DefaultModeResolver,
                ));
            let query_engine: Arc<dyn agent::QueryEngine> = Arc::new(ProviderQueryEngine::new(
                provider_engine.clone(),
                permission_resolver,
            ));
            let logs_dir = paths::token_logs_dir(handle)?;
            let token_stats = Arc::new(token_log::TokenStatsRecorder::new(pool.clone()));
            let session_logger = Arc::new(session_log::SessionLogger::new(logs_dir));
            let session_host: Arc<dyn SubagentSessionHost> =
                Arc::new(subagent::TauriSubagentHost::new(
                    app.handle().clone(),
                    pool.clone(),
                    role_states.clone(),
                    token_stats.clone(),
                    session_logger.clone(),
                ));
            let agent_tool = AgentTool::new(
                registry.clone(),
                tools.clone(),
                task_store.clone(),
                query_engine.clone(),
                mcp.clone(),
            )
            .with_chat_factory(chat_factory)
            .with_session_host(session_host);
            tools.register(agent_tool);

            {
                let conn = pool.get()?;
                if let Ok(s) = crate::data::settings::read(&conn) {
                    tools.set_global_deny(s.disabled_tools.clone());
                    crate::ai::agent::tools::set_tool_description_overrides(
                        s.tool_descriptions.clone(),
                    );
                    crate::ai::agent::tools::set_forced_tools(s.forced_tools.clone());
                    crate::ai::agent::exec::engine::set_agent_loop_max_retries(
                        s.agent_loop_max_retries.max(0) as u32,
                    );
                    crate::ai::agent::exec::engine::set_anti_loop_max_failures(
                        s.anti_loop_max_consecutive_failures,
                    );
                    crate::ai::http_proxy::set_from_settings(&s);
                }
                let _ = agents::sync_agent_registry(&registry, &conn);
            }

            app.manage(Arc::new(AppState {
                pool,
                generation_abort: Mutex::new(HashMap::new()),
                rewrite_aborts: Mutex::new(HashMap::new()),
                local_llama: state::LocalLlamaProcess::default(),
                agent_registry: registry,
                task_store,
                notifications: Arc::new(NotificationQueue::new()),
                engine: provider_engine,
                query_engine,
                mcp,
                tools,
                role_states,
                prompt_registry,
                token_stats,
                session_logger,
                input_root,
            }));

            let state = app.state::<Arc<AppState>>().inner().clone();
            backup::spawn_scheduler(app.handle().clone(), state);
            Ok(())
        })
        .on_window_event(|window, event| {
            // The phone reader is a second window. Closing the main window
            // must destroy it too, or the process keeps the simulator alive.
            if window.label() != "main" {
                return;
            }
            if matches!(event, tauri::WindowEvent::Destroyed) {
                if let Some(phone) = window.app_handle().get_webview_window("phone-reader") {
                    let _ = phone.destroy();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            settings::get_settings,
            settings::update_settings,
            settings::get_llm_model_catalog,
            local_server::local_llama_server_status,
            local_server::start_local_llama_server,
            local_server::stop_local_llama_server,
            rewrite::start_reader_rewrite,
            rewrite::cancel_reader_rewrite,
            settings::fetch_provider_models,
            settings::fetch_model_endpoints,
            settings::web_search,
            settings::novelai_status,
            shell::get_app_info,
            shell::open_path,
            shell::open_url,
            shell::toggle_devtools,
            clipboard::clipboard_write_text,
            clipboard::clipboard_write_rich,
            sessions::list_sessions,
            sessions::search_sessions,
            sessions::search_session_hits,
            sessions::create_session,
            sessions::rename_session,
            sessions::update_session_config,
            sessions::set_session_model,
            sessions::set_session_agent_type,
            sessions::set_session_agent_chain,
            sessions::set_session_workflow_phase,
            sessions::set_session_persona,
            sessions::update_session_runtime_prefs,
            sessions::update_session_anti_drift,
            sessions::trigger_session_anti_drift_refresh,
            projects::set_project_agent_chain,
            projects::update_project_anti_drift,
            sessions::delete_session,
            sessions::load_session,
            sessions::list_message_outline,
            sessions::list_messages_window,
            sessions::load_session_window,
            sessions::list_session_media,
            projects::list_projects,
            projects::create_project,
            projects::rename_project,
            projects::update_project_path,
            projects::delete_project,
            projects::reorder_projects,
            projects::assign_session_to_project,
            projects::update_project_config,
            messages::delete_message,
            messages::update_message_text,
            messages::update_message_images,
            attachments::quote_message_as_attachments,
            attachments::add_attachment_from_path,
            attachments::add_attachment_from_bytes,
            attachments::add_url_attachment,
            attachments::remove_attachment_draft,
            media_cmds::get_image_abs_path,
            generation::commands::cancel_generation,
            agents::answer_ask_user,
            agents::list_agent_tasks,
            agents::cancel_agent_task,
            agents::list_agents,
            agents::get_agent_definition,
            agents::list_custom_agents,
            agents::create_custom_agent,
            agents::update_custom_agent,
            agents::delete_custom_agent,
            agents::set_mcp_servers,
            agents::list_agent_tools,
            agents::list_agent_tool_specs,
            role_state::get_role_states,
            role_state::update_role_state,
            role_state::reorder_role_states,
            role_state::delete_role_state,
            tokens::get_token_usage_summary,
            tokens::get_token_usage_daily,
            tokens::get_token_usage_by_tool,
            tokens::list_token_usage_events,
            tokens::get_session_trace,
            generation::commands::generate_image,
            generation::commands::regenerate_image,
            generation::commands::save_cancelled_message,
            generation::summarize::summarize_context,
            media_cmds::edit_image,
            media_cmds::export_image,
            media_cmds::export_media,
            media_cmds::export_media_zip,
            media_cmds::delete_media,
            transfer::export_projects_archive,
            transfer::export_session_archive,
            transfer::import_archive,
            backup::create_backup,
            backup::restore_backup,
            backup::list_backups,
            backup::get_backup_status,
            project_io::write_project_file,
            project_io::read_project_file,
            project_io::list_pending_diffs,
            project_io::confirm_pending_diff,
            project_io::confirm_all_pending_diffs,
            reader_compute::compute_reader_chunk_layout,
            reader_compute::compute_inline_word_diff_cmd,
            project_fs::list_project_dir,
            project_fs::create_project_dir,
            project_fs::create_project_file,
            project_fs::rename_project_path,
            project_fs::copy_project_path,
            project_fs::import_external_path_to_project,
            project_fs::write_project_file_bytes,
            project_fs::delete_project_path,
            project_export::export_project_texts,
            project_rules::list_project_rules,
            project_rules::set_project_rule_enabled,
            skills::list_skills,
            skills::get_skill,
            skills::set_skill_enabled,
            skills::import_skill,
            skills::uninstall_skill,
            skills::get_skills_dir,
            skills::list_enabled_skills,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
