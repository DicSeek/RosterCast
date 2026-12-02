import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AppSettings,
  AiRouteDraftRequest,
  AiRouteDraftResponse,
  BanditStatsSnapshot,
  ClientAccessData,
  ClientDetectionItem,
  ClientImportOutcome,
  ClientRollbackOutcome,
  ClientSnippet,
  Config,
  ConfigPayload,
  DiagnosticExportResult,
  DiscoveredModel,
  GatewayStatus,
  GeneratedLocalToken,
  MetricsSummary,
  RouteExampleCheck,
  RouteGroup,
  RouteMember,
  ModelAvailabilityResult,
  MockDemoStatus,
  PreviewRouteInput,
  PreviewRouteResult,
  ProviderConfig,
  RequestTelemetry,
  RuntimeModeOverride,
  SaveConfigResult,
  SavingsLedgerSnapshot,
  SecretStatusItem,
  SemanticEngineStatus,
  SemanticMemorySummary,
  ValidationResult,
} from "./types";

export const api = {
  getGatewayStatus: () => invoke<GatewayStatus>("get_gateway_status"),
  startGateway: () => invoke<GatewayStatus>("start_gateway"),
  stopGateway: () => invoke<GatewayStatus>("stop_gateway"),
  restartGateway: () => invoke<GatewayStatus>("restart_gateway"),

  getConfig: () => invoke<ConfigPayload>("get_config"),
  validateConfig: (config: Config) =>
    invoke<ValidationResult>("validate_config", { config }),
  saveConfigDraft: (config: Config) =>
    invoke<GatewayStatus>("save_config_draft", { config }),
  saveAndReloadConfig: (config: Config) =>
    invoke<SaveConfigResult>("save_and_reload_config", { config }),

  setSecret: (keyName: string, value: string) =>
    invoke<SecretStatusItem>("set_secret", { keyName, value }),
  deleteSecret: (keyName: string) =>
    invoke<void>("delete_secret", { keyName }),
  fetchProviderModels: (provider: ProviderConfig, inlineApiKey?: string) =>
    invoke<DiscoveredModel[]>("fetch_provider_models", {
      provider,
      inlineApiKey: inlineApiKey?.trim() ? inlineApiKey.trim() : null,
    }),
  testModelAvailability: (provider: ProviderConfig, modelId: string, inlineApiKey?: string) =>
    invoke<ModelAvailabilityResult>("test_model_availability", {
      provider,
      modelId,
      inlineApiKey: inlineApiKey?.trim() || null,
    }),
  generateRouteGroupDraft: (request: AiRouteDraftRequest) =>
    invoke<AiRouteDraftResponse>("generate_route_group_draft", { request }),
  // Local control-plane command: inert return values, never persists or reloads.
  checkRouteGroupExamples: (group: RouteGroup, candidateConfig?: Config) =>
    invoke<RouteExampleCheck[]>("check_route_group_examples", {
      group, ...(candidateConfig ? { candidateConfig } : {}),
    }),
  listSecretStatuses: () =>
    invoke<SecretStatusItem[]>("list_secret_statuses"),
  generateLocalToken: (keyName?: string) =>
    invoke<GeneratedLocalToken>(
      "generate_local_token",
      keyName ? { keyName } : {},
    ),

  setRuntimeAutoRouteTarget: (target: string) =>
    invoke<GatewayStatus>("set_runtime_auto_route_target", { target }),
  setRuntimeModeOverride: (mode: RuntimeModeOverride) =>
    invoke<GatewayStatus>("set_runtime_mode_override", { mode }),
  previewRouteDecision: (input: PreviewRouteInput, candidateConfig?: Config) =>
    invoke<PreviewRouteResult>("preview_route_decision", {
      input,
      ...(candidateConfig ? { candidateConfig } : {}),
    }),

  getRecentRequests: (limit?: number) =>
    invoke<RequestTelemetry[]>(
      "get_recent_requests",
      limit === undefined ? {} : { limit },
    ),
  getMetricsSummary: () => invoke<MetricsSummary>("get_metrics_summary"),
  getSavingsLedger: (
    days = 7,
    utcOffsetMinutes = -new Date().getTimezoneOffset(),
  ) =>
    invoke<SavingsLedgerSnapshot>("get_savings_ledger", {
      days,
      utcOffsetMinutes,
    }),
  resetSavingsLedger: (
    days = 7,
    utcOffsetMinutes = -new Date().getTimezoneOffset(),
  ) =>
    invoke<SavingsLedgerSnapshot>("reset_savings_ledger", {
      days,
      utcOffsetMinutes,
    }),
  clearRecentRequests: () => invoke<void>("clear_recent_requests"),

  recordSemanticFeedback: (
    routeGroup: string,
    promptText: string,
    target: RouteMember,
  ) =>
    invoke<SemanticMemorySummary>("record_semantic_feedback", {
      routeGroup,
      promptText,
      target,
    }),
  listSemanticFeedback: () =>
    invoke<SemanticMemorySummary[]>("list_semantic_feedback"),
  deleteSemanticFeedback: (id: string) =>
    invoke<boolean>("delete_semantic_feedback", { id }),

  getBanditStats: () => invoke<BanditStatsSnapshot>("get_bandit_stats"),
  resetBanditState: () => invoke<BanditStatsSnapshot>("reset_bandit_state"),

  getSemanticEngineStatus: () =>
    invoke<SemanticEngineStatus>("get_semantic_engine_status"),
  downloadDefaultOnnxModel: (useMirror: boolean) =>
    invoke<SemanticEngineStatus>("download_default_onnx_model", { useMirror }),
  loadLocalOnnxModel: (modelPath: string, tokenizerPath?: string | null) =>
    invoke<SemanticEngineStatus>("load_local_onnx_model", {
      modelPath,
      tokenizerPath: tokenizerPath || null,
    }),
  unloadOnnxModel: () => invoke<SemanticEngineStatus>("unload_onnx_model"),

  startMockDemoMode: () =>
    invoke<[GatewayStatus, MockDemoStatus]>("start_mock_demo_mode"),
  stopMockDemoMode: () =>
    invoke<[GatewayStatus, MockDemoStatus]>("stop_mock_demo_mode"),
  getMockDemoStatus: () => invoke<MockDemoStatus>("get_mock_demo_status"),

  loadClientAccess: (forceRedetect = false) =>
    invoke<ClientAccessData>(
      forceRedetect ? "refresh_client_access" : "load_client_access",
    ),
  detectLocalClients: () =>
    invoke<ClientDetectionItem[]>("detect_local_clients"),
  generateClientSnippets: () =>
    invoke<ClientSnippet[]>("generate_client_snippets"),
  connectClient: (clientId: string, targetModel = "auto") =>
    invoke<ClientImportOutcome>("connect_client", { clientId, targetModel }),
  disconnectClient: (clientId: string) =>
    invoke<ClientRollbackOutcome>("disconnect_client", { clientId }),

  getAppSettings: () => invoke<AppSettings>("get_app_settings"),
  saveAppSettings: (settings: AppSettings) =>
    invoke<AppSettings>("save_app_settings", { settings }),
  openConfigDir: () => invoke<void>("open_config_dir"),
  exportDiagnosticReport: () =>
    invoke<DiagnosticExportResult>("export_diagnostic_report"),

  onStatusChanged: (
    cb: (status: GatewayStatus) => void,
  ): Promise<UnlistenFn> =>
    listen<GatewayStatus>("router://status-changed", (e) => cb(e.payload)),

  onRequestCompleted: (
    cb: (item: RequestTelemetry) => void,
  ): Promise<UnlistenFn> =>
    listen<RequestTelemetry>("router://request-completed", (e) => cb(e.payload)),

  onMetricsUpdated: (
    cb: (metrics: MetricsSummary) => void,
  ): Promise<UnlistenFn> =>
    listen<MetricsSummary>("router://metrics-updated", (e) => cb(e.payload)),
};
