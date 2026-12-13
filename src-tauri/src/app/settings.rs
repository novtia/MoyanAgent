use std::sync::Arc;

use serde::Deserialize;

use crate::data::{llm_catalog, settings};
use crate::error::AppError;

use super::state::AppState;

#[tauri::command]
pub fn get_settings(state: tauri::State<Arc<AppState>>) -> Result<settings::Settings, AppError> {
    let conn = state.conn()?;
    settings::read(&conn)
}

#[tauri::command]
pub fn update_settings(
    state: tauri::State<Arc<AppState>>,
    patch: settings::SettingsPatch,
) -> Result<settings::Settings, AppError> {
    let model_services_changed = patch.model_services.is_some();
    let conn = state.conn()?;
    let updated = settings::apply_patch(&conn, patch)?;
    if model_services_changed {
        crate::ai::providers::clear_all_sticky_vertex_endpoints();
    }
    state.tools.set_global_deny(updated.disabled_tools.clone());
    crate::ai::agent::tools::set_tool_description_overrides(updated.tool_descriptions.clone());
    crate::ai::agent::tools::set_forced_tools(updated.forced_tools.clone());
    crate::ai::agent::exec::engine::set_agent_loop_max_retries(
        updated.agent_loop_max_retries.max(0) as u32,
    );
    crate::ai::agent::exec::engine::set_anti_loop_max_failures(
        updated.anti_loop_max_consecutive_failures,
    );
    crate::ai::http_proxy::set_from_settings(&updated);
    super::agents::sync_agent_registry(&state.agent_registry, &conn)?;
    Ok(updated)
}

#[tauri::command]
pub fn get_llm_model_catalog(
    state: tauri::State<Arc<AppState>>,
) -> Result<llm_catalog::LlmModelCatalogDto, AppError> {
    let conn = state.conn()?;
    llm_catalog::fetch_for_frontend(&conn)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FetchProviderModelsArgs {
    pub(crate) sdk: String,
    pub(crate) endpoint: String,
    #[serde(default)]
    pub(crate) api_key: String,
}

/// Pull the live model catalog a provider advertises via its `/models`
/// endpoint so the settings dialog can browse and import models (with
/// context / pricing / capability metadata when the upstream provides it).
#[tauri::command]
pub async fn fetch_provider_models(
    args: FetchProviderModelsArgs,
) -> Result<Vec<crate::ai::providers::model_list::RemoteModelInfo>, AppError> {
    crate::ai::providers::model_list::fetch_models(&args.sdk, &args.endpoint, &args.api_key).await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FetchModelEndpointsArgs {
    pub(crate) endpoint: String,
    #[serde(default)]
    pub(crate) api_key: String,
    pub(crate) model_id: String,
}

/// Pull OpenRouter `/models/{id}/endpoints` so the model editor can offer
/// per-model upstream (`provider.only`) choices.
#[tauri::command]
pub async fn fetch_model_endpoints(
    args: FetchModelEndpointsArgs,
) -> Result<Vec<crate::ai::providers::model_list::RemoteModelEndpoint>, AppError> {
    crate::ai::providers::model_list::fetch_model_endpoints(
        &args.endpoint,
        &args.api_key,
        &args.model_id,
    )
    .await
}

/// Run a web search through the configured backend. Used by the manual search
/// UI; the agent uses the `WebSearch` tool which shares the same engine.
#[tauri::command]
pub async fn web_search(
    state: tauri::State<'_, Arc<AppState>>,
    query: String,
    max_results: Option<i64>,
) -> Result<crate::ai::search::SearchOutcome, AppError> {
    let config = {
        let conn = state.conn()?;
        settings::read_web_search_config(&conn)?
    };
    let max_results = crate::ai::search::clamp_max_results(max_results, config.max_results);
    crate::ai::search::run_search(
        &config,
        crate::ai::search::SearchQuery { query, max_results },
    )
    .await
}

/// Probe the saved (or just-typed) NovelAI token against `/user/subscription`.
#[tauri::command]
pub async fn novelai_status(
    state: tauri::State<'_, Arc<AppState>>,
    token: Option<String>,
) -> Result<crate::ai::nai::NovelAiStatus, AppError> {
    let token = match token
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Some(t) => t,
        None => {
            let conn = state.conn()?;
            settings::read_novelai_config(&conn).api_key
        }
    };
    Ok(crate::ai::nai::status_for_token(&token).await)
}
