// Isolated component fixture. No native IPC, real config, credentials or upstream.
// Run via the existing Vite dev server: /tests/classifier-acceptance.html.
// Preview results/traffic are synthetic; actual routing is tested in runtime_classifier.rs.
import React, { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { SmartRoutesPage } from "../src/pages/SmartRoutesPage";
import { TrafficPage } from "../src/pages/TrafficPage";
import { ProvidersPage } from "../src/pages/ProvidersPage";
import { ClientsPage } from "../src/pages/ClientsPage";
import { api } from "../src/lib/tauri";
import type { Config, RequestTelemetry } from "../src/lib/types";
import "../src/index.css";
const members = ["small", "large"].map(id => ({ provider: "offline", id }));
const config = {
  server: { listen: "127.0.0.1:0", token_env: "TEST_TOKEN", token_source: "env", responses: true, messages: true, chat: true },
  providers: ["offline", "judge-only"].map(name => ({ name, protocol: "responses", base_url: "http://127.0.0.1:1/v1", api_key_env: "MOCK_ONLY_KEY", secret_source: "env", auth_mode: "bearer", allow_insecure_loopback: true, default_anthropic_version: null, user_agent: null })),
  models: [...members, { provider: "judge-only", id: "judge" }, { provider: "offline", id: "non-text" }].map((m, i) => ({ ...m, tier: i === 1 ? "flagship" : "flash", context_window: 32000, max_output_tokens: 1000, capabilities: { text: i !== 3, images: true, function_tools: true, structured_output: true, upstream_state: true }, input_price_per_million_usd: null, output_price_per_million_usd: null })),
  routing: { model_alias_map: {}, max_connect_retries: 2, cross_provider_fallback_destinations: [] },
  route_groups: [{ id: "work", name: "分类器离线验收", description: "组件合成证据，非原生 IPC", enabled: true, members, rules: [{ id: "simple", name: "确定性轻量规则", match_mode: "any", conditions: [{ type: "keywords", keywords: ["simple"] }], target: members[0] }], default_member: members[0], on_no_match: "default" }],
} as Config;
let saved: Config | null = null;
let previews = 0;
let forbidden = 0;
const deny = async () => { forbidden++; throw new Error("Fixture forbids native/network actions"); };
api.generateRouteGroupDraft = deny;
api.connectClient = deny;
api.disconnectClient = deny;
api.setSecret = deny;
api.deleteSecret = deny;
api.fetchProviderModels = deny;
api.previewRouteDecision = async () => { previews++; return { ok: true, resolved_alias: null, target_tier: "flash", selected_model: "small", selected_provider: "offline", route_group: "work", matched_rule: "default", reason_code: "group:work:default", estimated_cost_usd: null, error_message: null }; };
api.loadClientAccess = async () => ({ detections: [{ id: "codex-cli", name: "Offline Codex", installed: true, detected_detail: "Synthetic", required_protocol: "responses", endpoint_ready: true, tiers_ready: true, importable: true, config_path: null, imported: false, has_backup: false, managed: false, auth_current: true, points_to: null, model: null }], snippets: [{ id: "codex-cli", title: "Offline Codex", protocol: "responses", protocol_label: "Responses", base_url: "http://127.0.0.1:1", recommended_models: ["auto"], config_snippet: "synthetic only", notes: "", rollback: "" }] });
const statuses = [{ key_name: "TEST_TOKEN", configured: true, source_used: "env", masked_preview: "TEST" }];
const row = { request_id: "classifier-success", timestamp_ms: 0, protocol: "responses", requested_model: "route/work", alias: "auto", target_tier: "flash", actual_model: "small", provider: "offline", reason_code: "group:work:llm", route_group: "work", matched_rule: "llm_classifier", attempts: 1, ttft_ms: 10, duration_ms: 20, status: "completed", error_code: null, usage: { input_tokens: 8, output_tokens: 3 }, estimated_cost_usd: null, actual_cost_usd: null, baseline_flagship_cost_usd: null, cost_status: "no_pricing" } as RequestTelemetry;
Object.assign(window, { classifierEvidence: () => ({ saved, previews, forbidden }) });
function Harness() {
  useEffect(() => {
    const theme = window.matchMedia("(prefers-color-scheme: dark)");
    const sync = () => document.documentElement.classList.toggle("dark", theme.matches);
    sync();
    theme.addEventListener("change", sync);
    return () => theme.removeEventListener("change", sync);
  }, []);
  const [cfg, setCfg] = useState(config);
  const [tab, setTab] = useState("smart");
  const providerConfig = structuredClone(config);
  providerConfig.route_groups[0].classifier = { enabled: false, model: { provider: "judge-only", id: "judge" }, mode: "after_rules", timeout_ms: 3000, max_input_chars: 2000, on_error: "reject", include_member_responsibilities: true };
  const clientConfig = structuredClone(config);
  clientConfig.providers[0].protocol = "messages";
  return <div className="min-h-screen space-y-4 bg-slate-100 p-5 text-slate-900 dark:bg-slate-950 dark:text-slate-100">
    <header className="flex flex-wrap gap-4 text-xs"><strong>隔离 UI fixture · 非原生 IPC / 非实际选路证据</strong>{["smart", "traffic", "providers", "clients"].map(name => <button key={name} data-testid={`tab-${name}`} onClick={() => setTab(name)}>{name}</button>)}</header>
    {tab === "smart" && <SmartRoutesPage config={cfg} onSaveConfig={async next => { saved = structuredClone(next); setCfg(next); return []; }} />}
    {tab === "traffic" && <TrafficPage requests={[row, { ...row, request_id: "classifier-fallback", matched_rule: null, reason_code: "group:work:llm:fallback" }, { ...row, request_id: "matched-rule-only", reason_code: "classifier_failed" }]} paused={false} onTogglePause={() => {}} onClear={async () => {}} />}
    {tab === "providers" && <ProvidersPage config={providerConfig} secretStatuses={statuses} onSaveDraft={async () => {}} onSaveConfig={async () => {}} onRefreshSecrets={async () => {}} />}
    {tab === "clients" && <ClientsPage config={clientConfig} tokenKeyName="TEST_TOKEN" tokenSource="env" secretStatuses={statuses} gatewayRunning={false} mockActive={false} onRefreshSecrets={async () => {}} />}
  </div>;
}
createRoot(document.getElementById("root")!).render(<Harness />);
