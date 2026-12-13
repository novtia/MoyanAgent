export interface ModelParamSettings {
  temperature: number | null;
  top_p: number | null;
  max_tokens: number | null;
  frequency_penalty: number | null;
  presence_penalty: number | null;
  /** When true, enables extended reasoning where the SDK supports it. */
  thinking_enabled: boolean | null;
  /** e.g. low / medium / high / max — forwarded as OpenAI `reasoning_effort` or Claude `output_config.effort`. */
  thinking_effort: string | null;
  /** Echo only: name of the writer the model imitates (sent as `persona`). */
  persona?: string | null;
  /** Whether `/NSFW` file-reading input mode is enabled on this session. */
  nsfw_input_mode?: boolean;
}

/** Per-1M-token rates for cost estimates (same unit as usage pricing). */
export interface ModelPricing {
  inputPer1M?: number | null;
  outputPer1M?: number | null;
  cacheReadPer1M?: number | null;
  cacheWritePer1M?: number | null;
}

export interface ModelServiceModel {
  id: string;
  name: string;
  group: string;
  capabilities: string[];
  /** Max context window (tokens); omit or null when unknown. */
  context_window?: number | null;
  /** Max completion / output tokens when known. */
  max_output_tokens?: number | null;
  /** Optional per-1M rates used by the usage cost estimate. */
  pricing?: ModelPricing | null;
  /** Input modalities from upstream catalogs (text|image|file|…). */
  input_modalities?: string[] | null;
  /** Output modalities from upstream catalogs (text|image|video|…). */
  output_modalities?: string[] | null;
  /**
   * OpenRouter `provider.only` slugs. Empty / omitted means automatic routing
   * across that model's available upstreams.
   */
  route_providers?: string[] | null;
}

/** One OpenRouter upstream for a model (`GET /models/{id}/endpoints`). */
export interface RemoteModelEndpoint {
  /** Routing slug used in `provider.only` / `provider.order`. */
  slug: string;
  /** Human-readable provider name. */
  name: string;
}

/** Rich model entry returned by `fetch_provider_models`. */
export interface RemoteModelInfo {
  id: string;
  name?: string | null;
  context_window?: number | null;
  max_output_tokens?: number | null;
  pricing?: ModelPricing | null;
  capabilities: string[];
  input_modalities?: string[] | null;
  output_modalities?: string[] | null;
}

export type ModelProviderSdk =
  | "openai"
  | "openai-responses"
  | "gemini"
  | "vertex"
  | "claude"
  | "grok"
  | "ark-images"
  | "ark-video"
  | "local";

export interface ModelProvider {
  id: string;
  name: string;
  /** Backend SDK adapter. Defaults to OpenAI chat completions when omitted. */
  sdk?: ModelProviderSdk | (string & {});
  avatar?: string;
  endpoint: string;
  api_key: string;
  /** When false, hidden from chat model picker and not used for requests. Default true. */
  enabled?: boolean;
  /**
   * When true and SDK is `openai-responses` on a Volcengine Ark endpoint,
   * enable explicit Session caching (`caching` + `previous_response_id`).
   */
  context_cache_enabled?: boolean;
  /**
   * Vertex `safetySettings` harm-block level: `off` / `none` / `high` /
   * `medium` / `low`. Empty / omitted uses Vertex's own default.
   */
  safety_threshold?: string | null;
  /**
   * Vertex PayGo tier: `priority` (provisioned throughput first) or
   * `priority_only`. Empty / omitted is Standard PayGo.
   */
  paygo?: string | null;
  /** When true and SDK is `vertex`, route calls through Vertex Batch Prediction. */
  batch_mode?: boolean;
  /** GCS bucket / prefix for Vertex batch input & output JSONL. */
  batch_gcs_bucket?: string;
  /** llama-server executable. Only used by the local SDK. */
  local_server_exe?: string;
  /** GGUF path the local start button loads. */
  local_model_path?: string;
  /** llama-server `-c` (context tokens). 0 or empty uses the default. */
  local_context_size?: number;
  models: ModelServiceModel[];
}

/** SDK adapter metadata + default models (from app catalog / DB). */
export interface ProviderSdkConfig {
  id: string;
  label: string;
  description: string;
  defaultName: string;
  defaultEndpoint: string;
  endpointPlaceholder: string;
  endpointHint: string;
  apiKeyPlaceholder: string;
  apiKeyHint: string;
  modelIdPlaceholder: string;
  modelIdHint: string;
  models: ModelServiceModel[];
}

export interface LlmModelCatalog {
  providerSdkOptions: ProviderSdkConfig[];
  builtinProviderPresets: ModelProvider[];
}

export interface Settings {
  api_key: string;
  endpoint: string;
  model: string;
  active_provider_id: string;
  model_services: ModelProvider[];
  /** Provider id of the quick model used for lightweight tasks (e.g. session title generation). */
  quick_model_provider_id: string;
  /** Model id of the quick model. */
  quick_model: string;
  /** System prompt the quick model uses to name sessions (built-in default when never customized). */
  quick_model_prompt: string;
  default_aspect_ratio: string;
  default_image_size: string;
  /** Global default for the composer thinking toggle (reasoning models only). */
  default_thinking_enabled: boolean;
  /** Global default reasoning effort; empty string means provider default (high). */
  default_thinking_effort: string;
  system_prompt: string;
  temperature: number | null;
  top_p: number | null;
  max_tokens: number | null;
  frequency_penalty: number | null;
  presence_penalty: number | null;
  history_turns: number;
  /** Master switch for the web-search tools/command. */
  web_search_enabled: boolean;
  /** Active search backend: `local` or an API provider kind. */
  web_search_backend: string;
  /** Engine used by the local scraper: `duckduckgo` | `bing`. */
  web_search_local_engine: string;
  /** Default number of hits to return. */
  web_search_max_results: number;
  /** Configured API search providers. */
  web_search_providers: WebSearchProviderConfig[];
  /** Master switch for modular auto-backup. */
  auto_backup_enabled: boolean;
  /** Custom backup root; empty means `{data_dir}/backups`. */
  auto_backup_dir: string;
  /** Chat-module auto-backup interval in minutes. */
  auto_backup_chat_interval_minutes: number;
  /** How many config/usage auto-backups to retain. */
  auto_backup_config_keep: number;
  /** How many chat auto-backups to retain. */
  auto_backup_chat_keep: number;
  /** Skill ids enabled for @ mention. */
  enabled_skill_ids: string[];
  /** Globally denied tool names. Empty means every registered tool stays available. */
  disabled_tools: string[];
  /** Per-tool description overrides sent to the model. Empty / omitted keeps the builtin. */
  tool_descriptions: Record<string, string>;
  /** Tool names forced on the opening Vertex turn. Empty means no force. */
  forced_tools: string[];
  /** Agent types the `Agent` tool is forbidden from dispatching. */
  disabled_agents: string[];
  /** When true, CreateDoc echoes the written body in the tool result. */
  create_doc_echo_content: boolean;
  /** When true, Edit treats a missing `replace_all` as true. */
  edit_replace_all_default: boolean;
  /** When true, Read prefixes each returned line with `[P001]`. */
  read_paragraph_labels: boolean;
  /** Reader toolbar: two full-width spaces at the start of each prose paragraph. */
  reader_first_line_indent: boolean;
  /** Reader toolbar: a blank line between adjacent prose paragraphs. */
  reader_paragraph_spacing: boolean;
  /** Master switch for the outbound HTTP/SOCKS proxy. */
  http_proxy_enabled: boolean;
  /** Proxy URL, e.g. `http://127.0.0.1:7890` or `socks5://127.0.0.1:7891`. */
  http_proxy_url: string;
  /** Max retries inside the agent loop on HTTP 429 / rate-limit errors (0–20). */
  agent_loop_max_retries: number;
  /** Global defaults for long-conversation anti-drift / instruction refresh. */
  anti_drift: AntiDriftConfig;
  /** Consecutive failures of the same tool before injecting anti-loop correction (0 disables). */
  anti_loop_max_consecutive_failures: number;
  /** NovelAI image-generation tool credentials and default parameters. */
  novelai: NovelAiSettings;
  /** Reader rewrite / expand prompts and sampling parameters. */
  rewrite: RewriteSettings;
}

/** Persisted NovelAI tool settings (Settings → Tools → NovelAI). */
export interface NovelAiSettings {
  api_key: string;
  model: string;
  width: number;
  height: number;
  sampler: string;
  noise_schedule: string;
  steps: number;
  scale: number;
  cfg_rescale: number;
  quality: string;
  v5_mode: string;
  uc_preset: string;
  uc: string;
  /** Weighted artist chain prepended before the model's prompt. */
  artists: string;
  straight_alpha: boolean;
}

export interface NovelAiSubscription {
  tier: number;
  tierName: string;
  active: boolean;
  opus: boolean;
  anlas: number;
  anlasFixed: number;
  anlasPurchased: number;
  usagePercent?: number | null;
  usageNegative: boolean;
  expiresAt?: unknown;
}

export interface NovelAiStatus {
  configured: boolean;
  hint: string;
  subscription: NovelAiSubscription | null;
  error?: string | null;
  errorStatus?: number | null;
}

/** Builtin API search kinds (local scraping is separate). */
export type WebSearchApiKind = "tavily" | "serper" | "bing";

/** Backend selector: `local` or a provider id / kind string. */
export type WebSearchBackend = "local" | string;

/** Credentials/config for one API search provider (persisted in settings). */
export interface WebSearchProviderConfig {
  id: string;
  /** Backend implementation: `tavily` | `serper` | `bing`. */
  kind: string;
  /** Display name; empty ⇒ fall back to kind label. */
  name?: string;
  api_key: string;
  endpoint?: string;
  enabled?: boolean;
}

/** A single web-search result row. */
export interface WebSearchHit {
  title: string;
  url: string;
  snippet: string;
  published?: string | null;
  source: string;
}

/** Full outcome of a `web_search` command call. */
export interface WebSearchOutcome {
  backend: string;
  query: string;
  hits: WebSearchHit[];
}

export interface SettingsPatch {
  api_key?: string;
  endpoint?: string;
  model?: string;
  active_provider_id?: string;
  model_services?: ModelProvider[];
  quick_model_provider_id?: string;
  quick_model?: string;
  /** Empty string restores the built-in prompt. */
  quick_model_prompt?: string;
  default_aspect_ratio?: string;
  default_image_size?: string;
  default_thinking_enabled?: boolean;
  default_thinking_effort?: string;
  system_prompt?: string;
  temperature?: number | null;
  top_p?: number | null;
  max_tokens?: number | null;
  frequency_penalty?: number | null;
  presence_penalty?: number | null;
  history_turns?: number;
  web_search_enabled?: boolean;
  web_search_backend?: string;
  web_search_local_engine?: string;
  web_search_max_results?: number;
  web_search_providers?: WebSearchProviderConfig[];
  auto_backup_enabled?: boolean;
  auto_backup_dir?: string;
  auto_backup_chat_interval_minutes?: number;
  auto_backup_config_keep?: number;
  auto_backup_chat_keep?: number;
  enabled_skill_ids?: string[];
  disabled_tools?: string[];
  tool_descriptions?: Record<string, string>;
  forced_tools?: string[];
  disabled_agents?: string[];
  create_doc_echo_content?: boolean;
  edit_replace_all_default?: boolean;
  read_paragraph_labels?: boolean;
  reader_first_line_indent?: boolean;
  reader_paragraph_spacing?: boolean;
  http_proxy_enabled?: boolean;
  http_proxy_url?: string;
  agent_loop_max_retries?: number;
  anti_drift?: AntiDriftConfig;
  anti_loop_max_consecutive_failures?: number;
  novelai?: NovelAiSettings;
  rewrite?: RewriteSettings;
}

/** Reader rewrite / expand prompts and the local rewrite model's sampling. */
export interface RewriteSettings {
  rewrite_prompt_enabled: boolean;
  expand_prompt_enabled: boolean;
  rewrite_instruction: string;
  expand_instruction: string;
  temperature: number;
  top_p: number;
  top_k: number;
  expand_max_tokens: number;
  repeat_penalty: number;
  chunk_chars: number;
  /** Maximum concurrent rewrite requests (1..=16). */
  concurrency?: number;
  /** When false, the whole passage is sent in one request. */
  auto_chunk: boolean;
  /** Score every sentence with jevnovel and append `【0.04】` before rewriting. */
  jev_enabled: boolean;
  /** Python interpreter that can run jevnovel's infer.py. */
  jev_python: string;
  /** Directory of the jevnovel weights (contains infer.py). */
  jev_dir: string;
  jev_device: string;
  /** Instruction sent with the scored text. */
  jev_instruction: string;
}

/** Static description of a registered agent tool. */
export interface AgentToolSpec {
  name: string;
  description: string;
  schema: unknown;
  read_only: boolean;
  concurrency_safe: boolean;
  uiMeta?: {
    streamingInputFields?: string[];
  };
}

export interface Session {
  id: string;
  title: string;
  model: string | null;
  /** Model provider (service) this session uses; null follows the global default. */
  provider_id: string | null;
  system_prompt: string;
  history_turns: number;
  llm_params: ModelParamSettings;
  /** Context window limit (tokens); null defers to model/catalog. */
  context_window: number | null;
  /** Cumulative usage (tokens) tracked for this session. */
  context_window_used: number;
  /** Main chat agent: `general-purpose` (Agent) or `Plan` (read-only planning). */
  agent_type: string;
  /**
   * Ordered agent flow chain. When set and non-empty the turn runs as a
   * streaming pipeline through each node in order; otherwise a single
   * `agent_type` run applies. Each entry is either a bare agent_type string or
   * a node carrying per-node config overrides (see {@link ChainEntry}).
   */
  agent_chain: ChainEntry[] | null;
  /** Project this session belongs to, if any. */
  project_id: string | null;
  /** Parent session id when this is a temporary subagent child session. */
  parent_session_id?: string | null;
  /** Hidden from the sidebar when true. */
  is_temporary?: boolean;
  /** Task id of the Agent tool run that spawned this temp session. */
  spawn_task_id?: string | null;
  /** Latest Volcengine Responses API response id for Session cache chaining. */
  last_response_id?: string | null;
  /** Thinking key used when the cache chain was created. */
  cache_thinking_key?: string | null;
  /** Per-session mid-conversation runtime state. */
  runtime_state?: SessionRuntimeState;
  /** Optional per-session anti-drift override; null/undefined inherits project/global. */
  anti_drift?: AntiDriftConfig | null;
  created_at: number;
  updated_at: number;
}

export type WorkflowPhase = "plan" | "execute" | "review";

export type AntiDriftMode = "auto_extract" | "custom" | "both";

export interface AntiDriftConfig {
  enabled: boolean;
  intervalTurns: number;
  minContextTokens: number;
  mode: AntiDriftMode;
  customPrompt: string;
  refreshBeforeFinal: boolean;
}

export interface SessionRuntimePrefs {
  style?: "concise" | "detailed" | "strict" | null;
  language?: "zh-CN" | "en-US" | "ja-JP" | null;
  outputFormat?: "markdown_structured" | "bullet_points" | "json_friendly" | null;
  syncReaderFocus: boolean;
}

export interface ReaderFocusContext {
  path: string;
  selection?: string | null;
  heading?: string | null;
}

export interface SessionRuntimeState {
  workflowPhase?: WorkflowPhase | null;
  lastInjectedPhase?: WorkflowPhase | null;
  activePersonaId?: string | null;
  lastInjectedPersonaId?: string | null;
  loadedSkillIds: string[];
  prefs: SessionRuntimePrefs;
  lastInjectedPrefs?: SessionRuntimePrefs | null;
  lastInjectedReaderPath?: string | null;
  turnsSinceRefresh: number;
  forceNextRefresh: boolean;
}

/**
 * Per-node config overrides applied to a single position in an agent flow
 * chain. Each field is optional; an omitted field keeps the agent's default.
 * These overrides live only inside the chain and never mutate the global
 * built-in / custom agent definition.
 */
export interface NodeOverrides {
  system_prompt?: string;
  model?: string | null;
  tools?: string[];
}

/** A chain node carrying per-node overrides. */
export interface ChainNode {
  agent_type: string;
  overrides?: NodeOverrides;
}

/**
 * Wire form of a chain entry: a bare `agent_type` string (no overrides) or a
 * {@link ChainNode} object. The backend serialises nodes without overrides
 * back to bare strings, so a loaded chain may mix both shapes.
 */
export type ChainEntry = string | ChainNode;

/** Full resolved configuration of an agent (from `get_agent_definition`). */
export interface AgentDefinitionInfo {
  agent_type: string;
  when_to_use: string;
  system_prompt: string;
  model: string | null;
  tools: string[];
  /** Tools removed from the allow-list even when `tools` is `["*"]`. */
  disallowed_tools?: string[];
  background: boolean;
  passthrough_output: boolean;
}

/** A user-defined sub-agent saved globally and reusable across sessions. */
export interface CustomAgent {
  agent_type: string;
  name: string;
  when_to_use: string;
  system_prompt: string;
  model: string | null;
  /** Allowed tool names. Empty means full tool access. */
  tools: string[];
  created_at: number;
  updated_at: number;
}

/** Summary of a built-in / registered agent definition (from `list_agents`). */
export interface AgentSummary {
  agent_type: string;
  when_to_use: string;
  background: boolean;
  tools: string[];
  disallowed_tools: string[];
  custom: boolean;
  enabled: boolean;
}

export interface SessionSummary {
  id: string;
  title: string;
  model: string | null;
  provider_id: string | null;
  system_prompt: string;
  history_turns: number;
  llm_params: ModelParamSettings;
  context_window: number | null;
  context_window_used: number;
  agent_type: string;
  updated_at: number;
  message_count: number;
  project_id: string | null;
  /** Present when API includes it; temp sessions are filtered server-side. */
  is_temporary?: boolean;
}

export interface Project {
  id: string;
  name: string;
  path: string | null;
  sort_order: number;
  /** Shared system prompt applied to all sessions in this project. */
  system_prompt: string;
  /** Number of history turns for project sessions. */
  history_turns: number;
  /** Shared LLM sampling params for project sessions. */
  llm_params: ModelParamSettings;
  /** Optional context window override (tokens) for project sessions. */
  context_window: number | null;
  /**
   * Shared agent flow chain applied to every session in this project. When set
   * and non-empty, conversations under the project run as the same multi-agent
   * pipeline; null means single-agent runs.
   */
  agent_chain: string[] | null;
  /** Optional project-wide anti-drift override; null inherits global settings. */
  anti_drift?: AntiDriftConfig | null;
  created_at: number;
  updated_at: number;
}

export interface ProjectDirEntry {
  name: string;
  path: string;
  isDir: boolean;
}

/** A project rule file under `<projectRoot>/.moyan/*.md`. */
export interface ProjectRule {
  name: string;
  path: string;
  enabled: boolean;
}

/** Text file payload from `read_project_file` (encoding preserved for save). */
export interface ProjectTextFile {
  text: string;
  encoding: string;
  hadBom: boolean;
}

/** One pending Edit review hunk from `list_pending_diffs`. */
export interface PendingDiffRow {
  id: string;
  sessionId: string;
  path: string;
  beforeSnippet: string;
  afterSnippet: string;
  textBefore: string;
  textAfter: string;
  encoding: string | null;
  hadBom: boolean;
  seq: number;
  createdAt: number;
}

/** Disk revert payload returned when rejecting a pending diff. */
export interface PendingDiffRevert {
  path: string;
  text: string;
  encoding: string | null;
  hadBom: boolean;
}

export const DEFAULT_TEXT_ENCODING = "utf-8";

export interface SessionSearchResult extends SessionSummary {
  match_message_id: string | null;
  match_role: "user" | "assistant" | "error" | string | null;
  match_text: string | null;
  match_created_at: number | null;
  match_count: number;
  title_match: boolean;
  project_id: string | null;
}

/** Per-message hit inside a session (chat find navigation). */
export interface SessionSearchHit {
  message_id: string;
  role: "user" | "assistant" | "error" | string;
  created_at: number;
  snippet: string;
  match_fields: string[];
}

/** Lightweight in-session timeline / virtual-list index row. */
export interface MessageOutlineItem {
  id: string;
  role: "user" | "assistant" | "error" | string;
  preview: string | null;
  created_at: number;
}

export interface ImageRefAbs {
  id: string;
  role: "input" | "output" | "edited" | string;
  rel_path: string;
  thumb_rel_path: string | null;
  abs_path: string;
  thumb_abs_path: string | null;
  mime: string;
  media_role: string | null;
  source_url: string | null;
  width: number | null;
  height: number | null;
  bytes: number | null;
  ord: number;
}

/**
 * One inline content block of an assistant message.
 *
 * Assistant messages are an *ordered list* of blocks so that thinking,
 * text, and tool calls render in the exact order they streamed in. The
 * agent loop can produce multiple thinking/text/tool blocks per
 * message (one set per inner turn) and the renderer must preserve that
 * interleaving — see the design note in
 * `docs/工具调用_ui_渲染.plan.md`.
 */
export type AssistantBlock =
  | {
      type: "thinking";
      content: string;
      /**
       * Epoch ms of the first reasoning delta in this block. Drives the live
       * timer while the block is the tip of the stream.
       */
      started_at?: number;
      /**
       * Span from the first reasoning delta to the last, in ms. Written on
       * every delta so it settles on the right value the moment reasoning
       * stops, and persisted with the message so a reloaded session still
       * shows how long the model thought.
       *
       * Absent on messages written before this field existed, and on providers
       * that hand over the whole reasoning in one chunk (there is no span to
       * measure) — the renderer shows no timer rather than a misleading zero.
       */
      duration_ms?: number;
    }
  | { type: "text"; content: string }
  | {
      type: "tool_use";
      id: string;
      tool: string;
      input: unknown;
      status: "pending" | "success" | "error";
      output?: unknown;
      is_error?: boolean;
      /**
       * True while the tool's input arguments are still streaming in (OpenAI
       * tool-call deltas). Cleared once the terminal `tool_use` event arrives
       * with the fully-parsed input. Used to drive live cursors / spinners and
       * to defer side-effects (e.g. opening the reader) until input is final.
       */
      streaming?: boolean;
      /**
       * Frontend-only display flag set when a `FixToolCall` successfully
       * amended this failed tool call in place.
       */
      amended?: boolean;
    }
  | {
      /**
       * Marks the start of an agent flow stage. Emitted before each agent in a
       * multi-agent chain so the renderer can show stage separators
       * (main -> state-machine -> fixer -> ...).
       */
      type: "agent_stage";
      agent_type: string;
      name?: string;
      index?: number;
    }
  | {
      /**
       * Emitted when a `/goal` autonomous run enters a new iteration.
       */
      type: "goal_iteration";
      iteration: number;
      max_iterations?: number | null;
    }
  | {
      /**
       * Emitted when a turn inside the agent loop hits HTTP 429 / rate limits
       * and automatically backs off to retry.
       */
      type: "retry";
      attempt: number;
      max_retries: number;
      delay_ms?: number;
      reason?: string;
    };

export interface MessageAbs {
  id: string;
  session_id: string;
  role: "user" | "assistant" | "error" | string;
  text: string | null;
  params: {
    aspect_ratio?: string;
    image_size?: string;
    video_mode?: "text" | "first_frame" | "first_last" | "reference" | string;
    video_duration?: number;
    video_resolution?: string;
    generate_audio?: boolean;
    watermark?: boolean;
    camera_fixed?: boolean;
    seed?: number;
    videos?: Array<{
      mime?: string;
      width?: number | null;
      height?: number | null;
      duration?: number | null;
    }>;
    thinking_content?: string | null;
    /** Dispatch prompt seeded into a temp subagent session (read-only in UI). */
    spawned_prompt?: boolean;
    /**
     * Ordered, streamed inline blocks for assistant messages. Newer
     * messages always populate this; older messages (created before the
     * blocks model existed) only carry `text` / `thinking_content` and
     * the renderer falls back to the legacy single-segment view.
     */
    blocks?: AssistantBlock[];
    usage?: {
      prompt_tokens?: number | null;
      completion_tokens?: number | null;
      total_tokens?: number | null;
      last_prompt_tokens?: number | null;
      cache_read_tokens?: number | null;
      cache_write_tokens?: number | null;
    };
    /**
     * Summary of the conversation up to and including this assistant message.
     * Later model turns see this instead of the earlier transcript. The
     * messages and tool calls themselves stay in the session.
     */
    context_summary?: {
      text: string;
      created_at: number;
      /** Rough size of the summary, used by the context ring. */
      tokens?: number;
      /** Temporary session that holds the summarisation dialogue. */
      child_session_id?: string;
      status?: "running" | "completed" | "failed";
    } | null;
  } | null;
  created_at: number;
  images: ImageRefAbs[];
}

export interface SessionWithMessagesAbs {
  session: Session;
  messages: MessageAbs[];
  /** Parent session title when viewing a temporary child session. */
  parent_title?: string | null;
}

export interface TokenUsageEventRow {
  id: string;
  created_at: number;
  event_kind: string;
  session_id?: string | null;
  correlation_id?: string | null;
  message_id?: string | null;
  agent_id?: string | null;
  agent_type?: string | null;
  model?: string | null;
  provider?: string | null;
  turn_index?: number | null;
  tool_name?: string | null;
  prompt_tokens?: number | null;
  completion_tokens?: number | null;
  total_tokens?: number | null;
  cache_read_tokens?: number | null;
  cache_write_tokens?: number | null;
  output_chars?: number | null;
  output_bytes?: number | null;
  is_error: boolean;
  metadata_json?: string | null;
  content_json?: string | null;
}

export interface ModelUsageRow {
  model: string;
  provider?: string | null;
  prompt_tokens: number;
  completion_tokens: number;
  total_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  event_count: number;
}

export interface TokenUsageSummary {
  prompt_tokens: number;
  completion_tokens: number;
  total_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  api_call_count: number;
  tool_call_count: number;
  turn_summary_count: number;
  by_model: ModelUsageRow[];
}

export interface DailyUsageRow {
  /** Local calendar date `YYYY-MM-DD`. */
  date: string;
  prompt_tokens: number;
  completion_tokens: number;
  total_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  api_call_count: number;
}

export interface ToolUsageRow {
  tool_name: string;
  call_count: number;
  error_count: number;
}

export interface AttachmentDraft {
  image_id: string;
  rel_path: string;
  thumb_rel_path: string | null;
  abs_path: string;
  thumb_abs_path: string | null;
  mime: string;
  media_role: string | null;
  source_url: string | null;
  width: number | null;
  height: number | null;
  bytes: number | null;
}

export type EditOp =
  | { type: "crop"; x: number; y: number; width: number; height: number }
  | { type: "resize"; width: number; height: number }
  | { type: "rotate"; degrees: number }
  | { type: "flip"; horizontal: boolean }
  | { type: "apply_mask"; mask_png_base64: string };

export interface GenerateResult {
  user_message: MessageAbs;
  assistant_message: MessageAbs;
}

export interface ImportResult {
  projects_imported: number;
  sessions_imported: number;
  messages_imported: number;
}

export type BackupModule = "config" | "chat" | "usage" | "full";
export type BackupKind = "auto" | "manual";

export interface BackupResult {
  path: string;
  module: BackupModule;
  created_at: number;
  kind: BackupKind;
  /** True when auto chat found no dirty sessions. */
  skipped?: boolean;
  scope?: "full" | "delta";
  session_count?: number;
}

export interface RestoreResult {
  module: BackupModule;
  path: string;
  requires_restart: boolean;
  warnings?: string[];
}

export interface BackupProgressEvent {
  op: "backup" | "restore" | string;
  phase: string;
  /** Overall 0–100 progress for the whole operation. */
  percent: number;
  current: number;
  total: number;
  detail: string;
}

export interface BackupListItem {
  path: string;
  module: BackupModule;
  kind: BackupKind;
  created_at: number;
  size_bytes: number;
}

export interface BackupStatus {
  enabled: boolean;
  backup_dir: string;
  busy: boolean;
  config_times: string[];
  chat_interval_minutes: number;
  config_keep: number;
  chat_keep: number;
  last_config_slot: string | null;
  last_chat_at_ms: number | null;
  last_usage_slot: string | null;
  last_full_at_ms: number | null;
  last_success_at_ms: number | null;
  last_error: string | null;
  next_config_slot: string | null;
  next_chat_at_ms: number | null;
}

/** Local skill package (SKILL.md). */
export interface SkillInfo {
  id: string;
  name: string;
  description: string;
  author: string;
  version: string;
  tags: string[];
  when_to_use: string;
  body: string;
  /** `builtin` | `user` */
  source: string;
  path: string;
  enabled: boolean;
}

export type SessionTraceKind =
  | "session_settings"
  | "context"
  | "user_message"
  | "assistant_turn"
  | "tool_call"
  | "turn_summary"
  | "error"
  | string;

export interface SessionTraceEntry {
  id: string;
  ts: number;
  kind: SessionTraceKind;
  session_id: string;
  correlation_id?: string | null;
  message_id?: string | null;
  agent_id?: string | null;
  agent_type?: string | null;
  turn_index?: number | null;
  tool_name?: string | null;
  started_at?: number | null;
  duration_ms?: number | null;
  data: Record<string, unknown>;
}

