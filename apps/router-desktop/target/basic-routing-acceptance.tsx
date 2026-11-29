// Browser-only acceptance fixture. Does not read real configuration, use keyring,
// contact providers, or implement a Rust routing/validation substitute.
import React from "react";
import { createRoot } from "react-dom/client";
import { mockIPC } from "@tauri-apps/api/mocks";
import { App } from "../src/App";
import { withExplicitBasicRouting } from "../src/lib/types";
import type { Config, GatewayStatus } from "../src/lib/types";
import "../src/index.css";

const config: Config = {
  server: {
    listen: "127.0.0.1:18787", token_env: "FIXTURE_LOCAL_TOKEN", token_source: "env",
    responses: true, messages: true, chat: true, max_body_bytes: 4194304,
    max_concurrency: 64, connect_timeout_ms: 5000, first_byte_timeout_ms: 30000,
    stream_idle_timeout_ms: 60000, request_timeout_ms: 300000, body_timeout_ms: 300000,
    shutdown_grace_ms: 5000,
  },
  providers: [
    { name: "lab-responses", base_url: "https://responses.example/v1", protocol: "responses", api_key_env: "FIXTURE_RESPONSES", secret_source: "env", auth_mode: "bearer", allow_insecure_loopback: false, default_anthropic_version: null, user_agent: null },
    { name: "lab-messages", base_url: "https://messages.example/v1", protocol: "messages", api_key_env: "FIXTURE_MESSAGES", secret_source: "env", auth_mode: "x_api_key", allow_insecure_loopback: false, default_anthropic_version: "2023-06-01", user_agent: null },
  ],
  models: Array.from({ length: 9 }, (_, i) => ({
    provider: i % 2 ? "lab-messages" : "lab-responses", id: `pool-model-${i + 1}`,
    tier: i < 2 ? "flash" as const : "flagship" as const,
    context_window: 128000, max_output_tokens: 8192,
    capabilities: { text: true, function_tools: true, images: true, structured_output: true, upstream_state: true },
    input_price_per_million_usd: 0.2, output_price_per_million_usd: 0.8,
  })),
  routing: {
    default_max_output_tokens: 4096, max_request_cost_usd: null,
    cross_provider_fallback_destinations: [], affinity_ttl_secs: 3600,
    affinity_capacity: 4096, max_connect_retries: 1,
    unrecognized_model_policy: "reject", model_alias_map: {},
  },
  route_groups: [{
    id: "lab-work", name: "工作组", description: "离线合成数据", enabled: true,
    members: [{ provider: "lab-responses", id: "pool-model-1" }, { provider: "lab-messages", id: "pool-model-2" }],
    default_member: { provider: "lab-responses", id: "pool-model-1" },
    rules: [], default_fallbacks: [], on_no_match: "default", allow_member_fallback: false,
  }],
};

const status: GatewayStatus = {
  running: false, listen_addr: null, configured_listen: config.server.listen,
  responses_enabled: true, messages_enabled: true, mode_override: "auto", uptime_secs: null, last_error: null,
};
const metrics = Object.fromEntries([
  "total_requests", "completed_requests", "failed_requests", "rejected_requests", "cancelled_requests",
  "flash_requests", "flagship_requests", "total_input_tokens", "total_output_tokens", "unknown_usage_requests",
  "no_pricing_requests", "total_actual_cost_usd", "total_estimated_cost_usd", "comparable_requests",
  "comparable_actual_cost_usd", "baseline_flagship_cost_usd", "estimated_savings_usd",
].map((key) => [key, 0]));
let loaded = structuredClone(config);
let saved: Config | null = null;
const calls: { command: string; config?: Config }[] = [];
Object.assign(window, { __basicRoutingAcceptance: { get loaded() { return loaded; }, get saved() { return saved; }, calls } });

// This checks normalization invariants, not Rust validation or disk persistence.
const migrated = withExplicitBasicRouting(config);
if (migrated.routing.basic_routing?.flash.length !== 2) throw new Error("legacy migration failed");
const empty = withExplicitBasicRouting({ ...config, routing: { ...config.routing, basic_routing: { flash: [], flagship: [] } } });
if (empty.routing.basic_routing?.flagship.length !== 0) throw new Error("explicit empty was inferred");

mockIPC((command, args) => {
  switch (command) {
    case "get_config": return { config: structuredClone(loaded), config_path: "offline-fixture/config.toml", load_warning: null };
    case "get_gateway_status": return status;
    case "list_secret_statuses": return [];
    case "get_metrics_summary": return { ...metrics, estimated_savings_pct: null, cost_has_unknowns: false };
    case "get_recent_requests": return [];
    case "get_mock_demo_status": return { active: false, mock_upstream_addr: null, demo_token_hint: null };
    case "get_app_settings": return { theme: "system", close_to_tray: true, autostart_gateway: false };
    case "save_app_settings": return args?.settings;
    case "save_config_draft":
    case "save_and_reload_config": {
      saved = structuredClone(args?.config as Config);
      loaded = structuredClone(saved);
      calls.push({ command, config: structuredClone(saved) });
      return command === "save_config_draft" ? status : { status, warnings: [] };
    }
    case "validate_config":
      calls.push({ command, config: structuredClone(args?.config as Config) });
      return { valid: true, warnings: ["仅验证组件参数传递：此 fixture 不执行 Rust 配置校验。"], error: null };
    case "fetch_provider_models":
      return [{ id: "api-new-model", display_name: "API new model", context_window: 128000, max_output_tokens: 8192 }];
    case "preview_route_decision":
      throw new Error("此 fixture 不执行 Rust 预演；真实选路由后端回归测试覆盖。");
    default: throw new Error(`Unexpected fixture IPC: ${command}`);
  }
}, { shouldMockEvents: true });

function Fixture() {
  const [version, setVersion] = React.useState(0);
  return <>
    <div className="border-b border-amber-300 bg-amber-50 px-4 py-2 text-xs text-amber-900" role="note">
      离线组件验收：合成模型 + mock IPC；不是原生桌面或 Rust 选路证据。
      <button className="ml-3 underline" onClick={() => { if (saved) loaded = structuredClone(saved); setVersion((v) => v + 1); }}>重挂载已保存配置</button>
      <button className="ml-3 underline" onClick={() => { loaded = structuredClone(config); saved = null; calls.length = 0; setVersion((v) => v + 1); }}>重置旧配置</button>
      <button className="ml-3 underline" onClick={() => { loaded = { ...structuredClone(config), models: [], route_groups: [], routing: { ...config.routing, basic_routing: { flash: [], flagship: [] } } }; setVersion((v) => v + 1); }}>空模型池样例</button>
    </div>
    <App key={version} />
  </>;
}

createRoot(document.getElementById("root")!).render(<Fixture />);
