import { useCallback, useEffect, useRef, useState } from "react";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { Layout, type NavTab } from "./components/Layout";
import { api } from "./lib/tauri";
import { withExplicitBasicRouting } from "./lib/types";
import type {
  AppSettings,
  Config,
  ConfigPayload,
  GatewayStatus,
  MetricsSummary,
  MockDemoStatus,
  RequestTelemetry,
  RuntimeModeOverride,
  SavingsLedgerSnapshot,
  SecretStatusItem,
} from "./lib/types";
import { ClientsPage } from "./pages/ClientsPage";
import { DashboardPage } from "./pages/DashboardPage";
import { ProvidersPage } from "./pages/ProvidersPage";
import { SettingsPage } from "./pages/SettingsPage";
import { SmartRoutesPage } from "./pages/SmartRoutesPage";
import { TrafficPage } from "./pages/TrafficPage";

const EMPTY_STATUS: GatewayStatus = {
  running: false,
  listen_addr: null,
  configured_listen: "127.0.0.1:8787",
  responses_enabled: true,
  messages_enabled: true,
  mode_override: "auto",
  auto_route_target: "auto",
  uptime_secs: null,
  last_error: null,
};

const EMPTY_METRICS: MetricsSummary = {
  total_requests: 0,
  completed_requests: 0,
  failed_requests: 0,
  rejected_requests: 0,
  cancelled_requests: 0,
  flash_requests: 0,
  flagship_requests: 0,
  total_input_tokens: 0,
  total_output_tokens: 0,
  flash_tokens: 0,
  flagship_tokens: 0,
  unknown_usage_requests: 0,
  no_pricing_requests: 0,
  estimated_only_requests: 0,
  total_actual_cost_usd: 0,
  total_estimated_cost_usd: 0,
  comparable_requests: 0,
  comparable_actual_cost_usd: 0,
  baseline_flagship_cost_usd: 0,
  estimated_savings_usd: 0,
  estimated_savings_pct: null,
  cost_has_unknowns: false,
  flash_avg_ttft_ms: null,
  flagship_avg_ttft_ms: null,
  flash_ttft_samples: 0,
  flagship_ttft_samples: 0,
  ttft_saved_per_flash_ms: null,
  ttft_speedup_ratio: null,
  estimated_total_ttft_saved_ms: null,
  flash_avg_duration_ms: null,
  flagship_avg_duration_ms: null,
};

/** 界面只保留最近这么多条遥测；后端环形缓冲最多 500 条，导出诊断不受影响。 */
const RECENT_TRAFFIC_LIMIT = 200;

export function App() {
  const [activeTab, setActiveTab] = useState<NavTab>("dashboard");
  const [status, setStatus] = useState<GatewayStatus>(EMPTY_STATUS);
  const [config, setConfig] = useState<Config | null>(null);
  const [diskDraft, setDiskDraft] = useState<Config | null>(null);
  const [hasUnappliedChanges, setHasUnappliedChanges] = useState(false);
  const [draftError, setDraftError] = useState<string | null>(null);
  const [applyBusy, setApplyBusy] = useState(false);
  const [configPath, setConfigPath] = useState("");
  const [secretStatuses, setSecretStatuses] = useState<SecretStatusItem[]>([]);
  const [metrics, setMetrics] = useState<MetricsSummary>(EMPTY_METRICS);
  const [ledger, setLedger] = useState<SavingsLedgerSnapshot | null>(null);
  const [requests, setRequests] = useState<RequestTelemetry[]>([]);
  const [mockStatus, setMockStatus] = useState<MockDemoStatus>({
    active: false,
    mock_upstream_addr: null,
    demo_token_hint: null,
  });
  const [appSettings, setAppSettings] = useState<AppSettings>({
    close_to_tray: true,
    autostart_gateway: true,
    theme: "system",
  });
  const [trafficPaused, setTrafficPaused] = useState(false);
  const [gatewayBusy, setGatewayBusy] = useState(false);
  const [mockBusy, setMockBusy] = useState(false);
  const [bannerError, setBannerError] = useState<string | null>(null);

  const refreshSecrets = useCallback(async () => {
    const secrets = await api.listSecretStatuses();
    setSecretStatuses(secrets);
  }, []);

  const acceptConfigPayload = useCallback((payload: ConfigPayload) => {
    const runtime = withExplicitBasicRouting({ ...payload.config, route_groups: payload.config.route_groups ?? [] });
    const draft = payload.draft_config ? withExplicitBasicRouting({ ...payload.draft_config, route_groups: payload.draft_config.route_groups ?? [] }) : null;
    // Keep editor props stable when only status/secrets changed.
    setConfig((previous) => JSON.stringify(previous) === JSON.stringify(runtime) ? previous : runtime);
    setDiskDraft((previous) => JSON.stringify(previous) === JSON.stringify(draft) ? previous : draft);
    setHasUnappliedChanges(payload.has_unapplied_changes);
    setDraftError(payload.draft_error);
    setConfigPath(payload.config_path);
    if (payload.load_warning) setBannerError(payload.load_warning);
  }, []);

  const refreshConfig = useCallback(async () => {
    acceptConfigPayload(await api.getConfig());
  }, [acceptConfigPayload]);

  const refreshLedger = useCallback(async () => {
    const snap = await api.getSavingsLedger(7);
    setLedger(snap);
  }, []);

  const refreshAll = useCallback(async () => {
    try {
      const [st, cfgPayload, secs, met, led, reqs, mock, settings] =
        await Promise.all([
          api.getGatewayStatus(),
          api.getConfig(),
          api.listSecretStatuses(),
          api.getMetricsSummary(),
          api.getSavingsLedger(7),
          api.getRecentRequests(RECENT_TRAFFIC_LIMIT),
          api.getMockDemoStatus(),
          api.getAppSettings(),
        ]);
      setStatus(st);
      acceptConfigPayload(cfgPayload);
      setSecretStatuses(secs);
      setMetrics(met);
      setLedger(led);
      setRequests(reqs);
      setMockStatus(mock);
      setAppSettings(settings);
    } catch (err) {
      setBannerError(
        err instanceof Error ? err.message : "无法连接到桌面 Rust 内核",
      );
    }
  }, [acceptConfigPayload]);

  useEffect(() => {
    void refreshAll();
  }, [refreshAll]);

  // Apply theme class to <html>
  useEffect(() => {
    const root = document.documentElement;
    const apply = (dark: boolean) => {
      if (dark) root.classList.add("dark");
      else root.classList.remove("dark");
    };
    if (appSettings.theme === "dark") {
      apply(true);
      return;
    }
    if (appSettings.theme === "light") {
      apply(false);
      return;
    }
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    apply(mq.matches);
    const handler = (e: MediaQueryListEvent) => apply(e.matches);
    mq.addEventListener("change", handler);
    return () => mq.removeEventListener("change", handler);
  }, [appSettings.theme]);

  // Subscribe to Tauri backend real-time events.
  // 用 ref 读取暂停状态，避免每次切换暂停都重订阅；
  // cancelled 标志确保清理先于 listen Promise 完成时也能正确注销（不泄漏监听器）。
  const trafficPausedRef = useRef(trafficPaused);
  trafficPausedRef.current = trafficPaused;

  useEffect(() => {
    let cancelled = false;
    const unlistens: Array<() => void> = [];
    const track = (p: Promise<UnlistenFn>) => {
      void p.then((fn) => {
        if (cancelled) fn();
        else unlistens.push(fn);
      });
    };
    track(api.onStatusChanged((s) => setStatus(s)));
    track(
      api.onRequestCompleted((item) => {
        if (!trafficPausedRef.current) {
          setRequests((prev) => [item, ...prev].slice(0, RECENT_TRAFFIC_LIMIT));
        }
      }),
    );
    track(
      api.onMetricsUpdated((m) => {
        setMetrics(m);
        void api
          .getSavingsLedger(7)
          .then((snap) => {
            if (!cancelled) setLedger(snap);
          })
          .catch(() => {});
      }),
    );
    return () => {
      cancelled = true;
      unlistens.forEach((fn) => fn());
    };
  }, []);

  const handleToggleGateway = async () => {
    setGatewayBusy(true);
    setBannerError(null);
    try {
      const next = status.running
        ? await api.stopGateway()
        : await api.startGateway();
      setStatus(next);
    } catch (err) {
      setBannerError(err instanceof Error ? err.message : String(err));
      const latest = await api.getGatewayStatus().catch(() => null);
      if (latest) setStatus(latest);
    } finally {
      setGatewayBusy(false);
    }
  };

  const handleChangeMode = async (mode: RuntimeModeOverride) => {
    const next = await api.setRuntimeModeOverride(mode);
    setStatus(next);
  };

  const handleStartMock = async () => {
    setMockBusy(true);
    setBannerError(null);
    try {
      const [gw, mock] = await api.startMockDemoMode();
      setStatus(gw);
      setMockStatus(mock);
      await refreshConfig();
      await refreshSecrets();
      await refreshLedger().catch(() => {});
    } catch (err) {
      setBannerError(err instanceof Error ? err.message : String(err));
    } finally {
      setMockBusy(false);
    }
  };

  const handleStopMock = async () => {
    setMockBusy(true);
    setBannerError(null);
    try {
      const [gw, mock] = await api.stopMockDemoMode();
      setStatus(gw);
      setMockStatus(mock);
      await refreshConfig();
      await refreshSecrets();
      await refreshLedger().catch(() => {});
    } catch (err) {
      setBannerError(err instanceof Error ? err.message : String(err));
    } finally {
      setMockBusy(false);
    }
  };

  const handleSaveDraft = async (nextConfig: Config) => {
    setBannerError(null);
    const explicit = withExplicitBasicRouting(nextConfig);
    const nextStatus = await api.saveConfigDraft(explicit);
    setStatus(nextStatus);
    // Never promote an unapplied draft into the runtime-facing config.
    await refreshConfig();
    await refreshSecrets();
  };

  const handleSaveConfig = async (nextConfig: Config, replaceDiskDraft = false) => {
    if (hasUnappliedChanges && !replaceDiskDraft) {
      throw new Error("磁盘上有未应用草稿；请先点击顶部「应用到网关（热重载）」，避免用运行时旧配置覆盖草稿。");
    }
    setBannerError(null);
    const explicit = withExplicitBasicRouting({ ...nextConfig, route_groups: nextConfig.route_groups ?? [] });
    const res = await api.saveAndReloadConfig(explicit);
    setStatus(res.status);
    // Persistence/apply succeeded. A status refresh failure must not turn it
    // into an apparent failed save that invites an unnecessary retry.
    try {
      await refreshConfig();
      setMockStatus(await api.getMockDemoStatus());
      await refreshSecrets();
    } catch (error) {
      setBannerError(`配置已保存并应用，但状态刷新失败：${error instanceof Error ? error.message : String(error)}`);
    }
    return res.warnings;
  };

  const handleApplyDiskDraft = async () => {
    if (!diskDraft) return;
    setApplyBusy(true);
    try {
      await handleSaveConfig(diskDraft, true);
    } catch (error) {
      setBannerError(`草稿未应用，网关仍保持原配置：${error instanceof Error ? error.message : String(error)}`);
    } finally {
      setApplyBusy(false);
    }
  };

  const handleChangeAutoTarget = async (target: string) => {
    setStatus(await api.setRuntimeAutoRouteTarget(target));
  };

  const handleSaveAppSettings = async (nextSettings: AppSettings) => {
    const saved = await api.saveAppSettings(nextSettings);
    setAppSettings(saved);
  };

  const handleResetLedger = async () => {
    const fresh = await api.resetSavingsLedger(7);
    setLedger(fresh);
  };

  const handleToggleTheme = () => {
    const order: AppSettings["theme"][] = ["system", "light", "dark"];
    const next = order[(order.indexOf(appSettings.theme) + 1) % order.length];
    void handleSaveAppSettings({ ...appSettings, theme: next });
  };

  return (
    <Layout
      activeTab={activeTab}
      onSelectTab={setActiveTab}
      status={status}
      mockStatus={mockStatus}
      theme={appSettings.theme}
      onToggleTheme={handleToggleTheme}
      onToggleGateway={handleToggleGateway}
      gatewayBusy={gatewayBusy}
    >
      {bannerError && (
        <div className="mx-auto mb-4 flex max-w-6xl items-center justify-between rounded-2xl border border-rose-500/20 bg-rose-500/[0.08] px-4 py-3 text-xs text-rose-800 dark:text-rose-200">
          <span className="leading-relaxed">{bannerError}</span>
          <button
            type="button"
            onClick={() => setBannerError(null)}
            className="ml-4 shrink-0 rounded-full px-2.5 py-1 font-medium hover:bg-rose-500/10"
          >
            关闭
          </button>
        </div>
      )}

      {(hasUnappliedChanges || draftError) && (
        <div role="status" className="mx-auto mb-4 flex max-w-6xl flex-wrap items-center justify-between gap-3 rounded-2xl border border-amber-500/25 bg-amber-500/[0.09] px-4 py-3 text-xs text-amber-900 dark:text-amber-100">
          <div>
            <strong className="font-semibold">{draftError ? "本地配置读取异常" : "有尚未生效的配置草稿"}</strong>
            <p className="mt-0.5 text-amber-800/90 dark:text-amber-200/85">{draftError ?? "模型与供应商页的修改目前仅保存在草稿中，点击右侧按钮立即应用到运行中的服务。"}</p>
            {mockStatus.active && <p className="mt-0.5 text-amber-800/80 dark:text-amber-200/80">应用后会自动退出离线演示模式。</p>}
          </div>
          <button type="button" disabled={applyBusy || gatewayBusy || !diskDraft || Boolean(draftError)} onClick={() => void handleApplyDiskDraft()}
            className="shrink-0 rounded-full bg-amber-600 px-3.5 py-1.5 text-xs font-medium text-white shadow-sm transition-all hover:bg-amber-700 disabled:opacity-50">
            {applyBusy ? "应用中…" : "立即应用"}
          </button>
        </div>
      )}

      {activeTab === "dashboard" && (
        <DashboardPage
          config={config}
          status={status}
          metrics={metrics}
          ledger={ledger}
          requests={requests}
          mockStatus={mockStatus}
          onChangeMode={handleChangeMode}
          onChangeAutoTarget={handleChangeAutoTarget}
          onStartMock={handleStartMock}
          onStopMock={handleStopMock}
          onGoPricing={() => setActiveTab("providers")}
          onGoSettings={() => setActiveTab("settings")}
          onResetLedger={handleResetLedger}
          mockBusy={mockBusy}
        />
      )}

      {activeTab === "providers" && config && (
        <ProvidersPage
          config={diskDraft ?? config}
          secretStatuses={secretStatuses}
          onSaveDraft={handleSaveDraft}
          onSaveConfig={async (next) => {
            await handleSaveConfig(next, true);
          }}
          onRefreshSecrets={refreshSecrets}
        />
      )}

      {activeTab === "traffic" && (
        <TrafficPage
          requests={requests}
          metrics={metrics}
          ledger={ledger}
          mockActive={mockStatus.active}
          config={config}
          paused={trafficPaused}
          onTogglePause={() => setTrafficPaused((p) => !p)}
          onClear={async () => {
            await api.clearRecentRequests();
            setRequests([]);
          }}
          onSaveConfig={async (next) => {
            await handleSaveConfig(next, false);
          }}
          onGoPricing={() => setActiveTab("providers")}
        />
      )}

      {activeTab === "clients" && (
        <ClientsPage
          config={config}
          tokenKeyName={config?.server.token_env ?? "ROUTER_LOCAL_TOKEN"}
          tokenSource={config?.server.token_source ?? "env_or_keyring"}
          secretStatuses={secretStatuses}
          gatewayRunning={status.running}
          mockActive={mockStatus.active}
          onRefreshSecrets={refreshSecrets}
        />
      )}

      {activeTab === "settings" && config && (
        <SettingsPage
          config={config}
          configPath={configPath}
          secretStatuses={secretStatuses}
          gatewayRunning={status.running}
          mockActive={mockStatus.active}
          appSettings={appSettings}
          onSaveConfig={async (next) => {
            await handleSaveConfig(next);
          }}
          onSaveAppSettings={handleSaveAppSettings}
          onRefreshSecrets={refreshSecrets}
        />
      )}

      {activeTab === "smart-routes" && config && (
        <SmartRoutesPage config={config} onSaveConfig={handleSaveConfig} />
      )}
    </Layout>
  );
}

export default App;
