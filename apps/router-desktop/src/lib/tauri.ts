import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AppSettings,
  AiRouteDraftRequest,
  AiRouteDraftResponse,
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
  MigrationDraftOutcome,
  ReplayComparisonItem,
  RouteExampleCheck,
  RouteGroup,
  ModelAvailabilityResult,
  MockDemoStatus,
  PreviewRouteInput,
  PreviewRouteResult,
  ProviderConfig,
  RequestTelemetry,
  RuntimeModeOverride,
  SaveConfigResult,
  SecretStatusItem,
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
  // Local control-plane commands: inert return values, never persist or reload.
  buildHybridMigrationDraft: (legacyGroup: RouteGroup, candidateConfig?: Config) =>
    invoke<MigrationDraftOutcome>("build_hybrid_migration_draft", {
      legacyGroup, ...(candidateConfig ? { candidateConfig } : {}),
    }),
  replayRouteGroupComparison: (legacyGroup: RouteGroup, candidateGroup: RouteGroup, cases: PreviewRouteInput[], candidateConfig?: Config) =>
    invoke<ReplayComparisonItem[]>("replay_route_group_comparison", {
      legacyGroup, candidateGroup, cases, ...(candidateConfig ? { candidateConfig } : {}),
    }),
  rollbackRouteGroupToLegacy: (group: RouteGroup) =>
    invoke<RouteGroup>("rollback_route_group_to_legacy", { group }),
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
  clearRecentRequests: () => invoke<void>("clear_recent_requests"),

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
