export type Protocol = "responses" | "messages";
export type AuthMode = "bearer" | "x_api_key";
export type Tier = "flash" | "flagship";
export type ModelAlias = "auto" | "fast" | "strong";
export type UnrecognizedModelPolicy = "reject" | "map_to_auto";
export type DifficultyPolicy = "balanced" | "conservative" | "cost_first";
export type SecretSource = "env_or_keyring" | "env" | "keyring";
export type RuntimeModeOverride = "auto" | "force_flash" | "force_flagship";
export type CostStatus =
  | "estimated_only"
  | "reconciled"
  | "unknown_usage"
  | "no_pricing";

export interface GatewayStatus {
  running: boolean;
  listen_addr: string | null;
  configured_listen: string;
  responses_enabled: boolean;
  messages_enabled: boolean;
  mode_override: RuntimeModeOverride;
  auto_route_target: string;
  uptime_secs: number | null;
  last_error: string | null;
}

export interface ServerConfig {
  listen: string;
  allow_non_loopback?: boolean;
  token_env: string;
  token_source: SecretSource;
  responses: boolean;
  messages: boolean;
  /** null = automatic (enabled when either upstream protocol is enabled). */
  chat: boolean | null;
  max_body_bytes: number;
  max_concurrency: number;
  connect_timeout_ms: number;
  first_byte_timeout_ms: number;
  stream_idle_timeout_ms: number;
  request_timeout_ms: number;
  /** 入站请求体读取时限；超时后拒绝请求并归还并发名额。 */
  body_timeout_ms: number;
  shutdown_grace_ms: number;
}

export interface ProviderConfig {
  name: string;
  base_url: string;
  protocol: Protocol;
  api_key_env: string;
  secret_source: SecretSource;
  auth_mode: AuthMode | null;
  allow_insecure_loopback: boolean;
  default_anthropic_version: string | null;
  user_agent: string | null;
}

export interface ModelAvailabilityResult {
  ok: boolean;
  latency_ms: number;
  reply_preview: string | null;
  message: string;
}

export interface Capabilities {
  text: boolean;
  function_tools: boolean;
  images: boolean;
  structured_output: boolean;
  upstream_state: boolean;
}

export type ReasoningEffort = "none" | "low" | "medium" | "high" | "xhigh";

export interface ModelConfig {
  provider: string;
  id: string;
  tier?: Tier | null;
  reasoning_effort?: ReasoningEffort | null;
  context_window: number;
  max_output_tokens: number;
  capabilities: Capabilities;
  input_price_per_million_usd: number | null;
  output_price_per_million_usd: number | null;
  cache_read_price_per_million_usd?: number | null;
  cache_write_price_per_million_usd?: number | null;
}

export type ProviderSelectionPolicy = "config_order" | "balanced" | "fastest" | "cheapest";
export type BanditMode = "off" | "shadow" | "active";

export interface BanditRoutingConfig {
  mode: BanditMode;
  exploration_alpha?: number;
  cost_weight?: number;
  latency_weight?: number;
  min_observations_before_active?: number;
  penalize_tool_errors?: boolean;
  discount_factor?: number;
}

export interface BanditArmSnapshot {
  provider: string;
  model_id: string;
  pulls: number;
  avg_reward: number;
  implicit_penalties: number;
}

export interface BanditStatsSnapshot {
  total_decisions: number;
  shadow_agreements: number;
  shadow_disagreements: number;
  agreement_rate: number | null;
  implicit_penalties_detected: number;
  shadow_log_entries?: number;
  arms: BanditArmSnapshot[];
}

export interface SemanticRoutingConfig {
  enabled: boolean;
  memory_min_similarity?: number;
  memory_min_margin?: number;
  role_min_similarity?: number;
  role_min_margin?: number;
}

export interface BasicRoutingConfig {
  flash: RouteMember[];
  flagship: RouteMember[];
}

export interface RoutingConfig {
  difficulty_policy?: DifficultyPolicy;
  provider_selection_policy?: ProviderSelectionPolicy;
  semantic_routing?: SemanticRoutingConfig;
  bandit?: BanditRoutingConfig;
  basic_routing?: BasicRoutingConfig | null;
  default_max_output_tokens: number;
  max_request_cost_usd: number | null;
  cross_provider_fallback_destinations: string[];
  affinity_ttl_secs: number;
  affinity_capacity: number;
  max_connect_retries: number;
  unrecognized_model_policy: UnrecognizedModelPolicy;
  model_alias_map: Record<string, ModelAlias>;
}

export interface RouteMember {
  provider: string;
  id: string;
}

export type RouteCondition =
  | { type: "keywords"; keywords: string[] }
  | { type: "action_object"; pattern: RoleActionObjectPattern }
  | { type: "has_images" }
  | { type: "input_length"; min: number | null; max: number | null }
  | { type: "tool_error" }
  | { type: "structured_output" }
  | { type: "difficulty"; difficulty: "simple" | "complex" };

export interface RouteRule {
  id: string;
  name: string;
  match_mode: "any" | "all";
  conditions: RouteCondition[];
  target: RouteMember;
  fallback_members?: RouteMember[];
}

export interface AiRouteDraftRequest {
  description: string;
  members: RouteMember[];
  orchestrator: RouteMember;
  current_group: RouteGroup;
}

export interface AiRouteDraftResponse {
  group: RouteGroup;
  warnings: string[];
}

export type ClassifierFallback = "fallback_to_rules_or_default" | "reject";

export interface RouteClassifierConfig {
  enabled: boolean;
  model: RouteMember;
  timeout_ms: number;
  max_input_chars: number;
  on_error: ClassifierFallback;
  include_member_responsibilities: boolean;
  recent_history_turns?: number;
  max_history_chars?: number;
}

export type RoleBuiltinTemplate = "engineering_analysis" | "writing_translation" | "general_light";

export interface RoleActionObjectPattern {
  actions: string[];
  objects: string[];
  max_gap_chars: number;
  allow_object_before_action: boolean;
}

/** Empty evidence is valid: custom prose/examples alone are not executable signals. */
export interface RoleLocalEvidence {
  deliverables?: string[];
  actions?: string[];
  action_object_patterns?: RoleActionObjectPattern[];
  independent_signals?: string[];
  exclusions?: string[];
  builtin_template?: RoleBuiltinTemplate | null;
  light_task_mode: boolean;
}

export interface RouteRoleConfig {
  id: string;
  name: string;
  description?: string | null;
  target: RouteMember;
  fallback_members?: RouteMember[];
  evidence: RoleLocalEvidence;
  positive_examples?: string[];
  negative_examples?: string[];
}

export interface RouteGroup {
  id: string;
  name: string;
  description: string;
  enabled: boolean;
  members: RouteMember[];
  hard_rules?: RouteRule[];
  roles?: RouteRoleConfig[];
  default_member: RouteMember;
  default_fallbacks?: RouteMember[];
  allow_member_fallback?: boolean;
  on_no_match: "default" | "reject";
  classifier?: RouteClassifierConfig | null;
}

export interface Config {
  server: ServerConfig;
  providers: ProviderConfig[];
  models: ModelConfig[];
  routing: RoutingConfig;
  route_groups: RouteGroup[];
}

/** Convert a legacy tier-tagged config into an explicit editable draft. */
export function withExplicitBasicRouting(config: Config): Config {
  if (config.routing.basic_routing != null) return config;
  const flash: RouteMember[] = [];
  const flagship: RouteMember[] = [];
  for (const model of config.models) {
    const member = { provider: model.provider, id: model.id };
    if (model.tier === "flash") flash.push(member);
    else flagship.push(member);
  }
  return {
    ...config,
    routing: { ...config.routing, basic_routing: { flash, flagship } },
  };
}

export interface ConfigPayload {
  config: Config;
  draft_config: Config | null;
  has_unapplied_changes: boolean;
  draft_error: string | null;
  config_path: string;
  load_warning: string | null;
}

export interface ValidationResult {
  valid: boolean;
  warnings: string[];
  error: string | null;
}

export interface SaveConfigResult {
  status: GatewayStatus;
  warnings: string[];
}

export interface SecretStatusItem {
  key_name: string;
  configured: boolean;
  source_used: string | null;
  masked_preview: string | null;
}

export interface DiscoveredModel {
  id: string;
  display_name: string | null;
  owned_by: string | null;
  context_window: number | null;
  max_output_tokens: number | null;
}

export interface GeneratedLocalToken extends SecretStatusItem {}

export type PreviewInbound = "responses" | "messages" | "chat";

export interface PreviewRouteInput {
  inbound?: PreviewInbound | null;
  protocol?: Protocol | null;
  requested_model: string;
  user_text: string;
  prior_user_texts: string[];
  simulate_tool_error: boolean;
  require_images: boolean;
  require_structured_output: boolean;
  estimated_input_tokens?: number | null;
}

/** Rust RoutingAudit is serde(flatten), not a nested `audit` object. */
export interface RoutingAudit {
  decision_layer?: string | null;
  matched_role?: string | null;
  decision_reason?: string | null;
  classifier_invoked?: boolean | null;
  used_fallback?: boolean | null;
  routing_duration_us?: number | null;
}

export interface RouteExampleCheck {
  role_id: string;
  expectation: "positive" | "negative";
  example_index: number;
  expected_member: RouteMember;
  /** null = unresolved/blocked, not a pass. */
  passed: boolean | null;
  preview: PreviewRouteResult;
}

export interface PreviewRouteResult extends RoutingAudit {
  pending_remote_classifier?: boolean | null;
  local_undecided_reason?: string | null;
  classifier_skip_reason?: string | null;
  evidence_summary?: string[] | null;
  shadowed_rules?: string[] | null;
  classifier_notice?: string | null;
  ok: boolean;
  resolved_alias: ModelAlias | null;
  target_tier: Tier | null;
  selected_model: string | null;
  selected_provider: string | null;
  route_group?: string | null;
  matched_rule?: string | null;
  reason_code: string;
  estimated_cost_usd: number | null;
  error_message: string | null;
}

export interface UsageStats {
  input_tokens: number | null;
  output_tokens: number | null;
  cache_read_input_tokens?: number | null;
  cache_creation_input_tokens?: number | null;
}

export interface RequestTelemetry extends RoutingAudit {
  request_id: string;
  timestamp_ms: number;
  protocol: Protocol;
  requested_model: string;
  alias: ModelAlias;
  target_tier: Tier | null;
  actual_model: string | null;
  provider: string | null;
  reason_code: string;
  route_group?: string | null;
  matched_rule?: string | null;
  attempts: number;
  ttft_ms: number | null;
  duration_ms: number;
  status: string;
  error_code: string | null;
  usage: UsageStats;
  estimated_cost_usd: number | null;
  actual_cost_usd: number | null;
  baseline_flagship_cost_usd: number | null;
  cost_status: CostStatus;
}

export interface MetricsSummary {
  total_requests: number;
  completed_requests: number;
  failed_requests: number;
  rejected_requests: number;
  cancelled_requests: number;
  flash_requests: number;
  flagship_requests: number;
  total_input_tokens: number;
  total_output_tokens: number;
  total_cache_read_tokens?: number;
  total_cache_creation_tokens?: number;
  flash_tokens: number;
  flagship_tokens: number;
  unknown_usage_requests: number;
  no_pricing_requests: number;
  estimated_only_requests: number;
  total_actual_cost_usd: number;
  total_estimated_cost_usd: number;
  comparable_requests: number;
  comparable_actual_cost_usd: number;
  baseline_flagship_cost_usd: number;
  estimated_savings_usd: number;
  estimated_savings_pct: number | null;
  cost_has_unknowns: boolean;
  flash_avg_ttft_ms: number | null;
  flagship_avg_ttft_ms: number | null;
  flash_ttft_samples: number;
  flagship_ttft_samples: number;
  ttft_saved_per_flash_ms: number | null;
  ttft_speedup_ratio: number | null;
  estimated_total_ttft_saved_ms: number | null;
  flash_avg_duration_ms: number | null;
  flagship_avg_duration_ms: number | null;
}

export interface DailyLedgerEntry {
  date: string;
  label: string;
  total_requests: number;
  completed_requests: number;
  flash_requests: number;
  flagship_requests: number;
  flash_tokens: number;
  flagship_tokens: number;
  cache_read_tokens?: number;
  cache_creation_tokens?: number;
  comparable_requests: number;
  estimated_only_requests: number;
  comparable_actual_cost_usd: number;
  baseline_flagship_cost_usd: number;
  estimated_savings_usd: number;
  estimated_savings_pct: number | null;
  flash_avg_ttft_ms: number | null;
  flagship_avg_ttft_ms: number | null;
  ttft_saved_per_flash_ms: number | null;
  estimated_total_ttft_saved_ms: number | null;
}

export interface SavingsLedgerSnapshot {
  window_days: number;
  persisted: boolean;
  recording_enabled: boolean;
  active_days: number;
  totals: MetricsSummary;
  daily: DailyLedgerEntry[];
}

export interface MockDemoStatus {
  active: boolean;
  mock_upstream_addr: string | null;
  demo_token_hint: string | null;
}

export interface ClientDetectionItem {
  id: string;
  name: string;
  installed: boolean;
  detected_detail: string;
  required_protocol: Protocol;
  endpoint_ready: boolean;
  tiers_ready: boolean;
  importable: boolean;
  config_path: string | null;
  imported: boolean;
  has_backup: boolean;
  /** 是否存在当前接入的元数据（即使备份已被手动删除）。 */
  managed: boolean;
  /** 客户端里写入的令牌是否仍与当前本机网关令牌一致。 */
  auth_current: boolean;
  /** 客户端配置当前指向的 Base URL；null 表示未配置自定义地址。 */
  points_to: string | null;
  /** 客户端当前选用的模型/别名（仅用于展示）。 */
  model: string | null;
}

export interface ClientImportOutcome {
  client_id: string;
  config_path: string;
  backup_path: string | null;
  backup_created: boolean;
  config_was_absent: boolean;
  changes: string[];
}

export interface ClientRollbackOutcome {
  client_id: string;
  config_path: string;
  /** 恢复所用的备份；null 表示没有备份，只移除了本网关写入的键。 */
  restored_from: string | null;
}

export interface ClientAccessData {
  detections: ClientDetectionItem[];
  snippets: ClientSnippet[];
}

export interface ClientSnippet {
  id: string;
  title: string;
  protocol: Protocol;
  /** 协议的展示名，如 Messages、Responses、Chat Completions。 */
  protocol_label: string;
  base_url: string;
  recommended_models: string[];
  config_snippet: string;
  notes: string;
  rollback: string;
}

export interface AppSettings {
  close_to_tray: boolean;
  theme: "system" | "dark" | "light";
  autostart_gateway: boolean;
}

export interface SemanticMemorySummary {
  id: string;
  route_group: string;
  prompt_preview: string;
  target: RouteMember;
  created_at_ms: number;
  hit_count: number;
}

export interface SemanticEngineStatus {
  backend: string;
  dim: number;
  onnx_compiled: boolean;
  onnx_loaded: boolean;
  model_path: string | null;
  memory_count: number;
}

export interface DiagnosticExportResult {
  saved_path: string;
  report_json: string;
  sentinel_leaks_found: number;
}
