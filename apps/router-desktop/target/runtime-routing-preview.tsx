// Isolated browser preview: synthetic data + mock IPC only. No native IPC,
// filesystem, keyring, client configuration or provider calls are performed.
import React from "react";
import { createRoot } from "react-dom/client";
import { mockIPC } from "@tauri-apps/api/mocks";
import { App } from "../src/App";
import type { Config, GatewayStatus } from "../src/lib/types";
import "../src/index.css";

const member = (id: string) => ({ provider: "preview-provider", id });
let runtime: Config = {
  server: { listen: "127.0.0.1:18787", token_env: "PREVIEW_LOCAL_TOKEN", token_source: "env", responses: true, messages: true, chat: true, max_body_bytes: 4194304, max_concurrency: 64, connect_timeout_ms: 5000, first_byte_timeout_ms: 30000, stream_idle_timeout_ms: 60000, request_timeout_ms: 300000, body_timeout_ms: 300000, shutdown_grace_ms: 5000 },
  providers: [{ name: "preview-provider", base_url: "https://preview.invalid/v1", protocol: "responses", api_key_env: "PREVIEW_PROVIDER_TOKEN", secret_source: "env", auth_mode: "bearer", allow_insecure_loopback: false, default_anthropic_version: null, user_agent: null }],
  models: ["preview-fast", "preview-strong"].map(id => ({ ...member(id), context_window: 128000, max_output_tokens: 32768, capabilities: { text: true, function_tools: true, images: true, structured_output: true, upstream_state: true }, input_price_per_million_usd: null, output_price_per_million_usd: null })),
  routing: { basic_routing: { flash: [member("preview-fast")], flagship: [member("preview-strong")] }, default_max_output_tokens: 4096, max_request_cost_usd: null, cross_provider_fallback_destinations: [], affinity_ttl_secs: 3600, affinity_capacity: 4096, max_connect_retries: 1, unrecognized_model_policy: "reject", model_alias_map: {} },
  route_groups: [{ id: "work", name: "工作路由组", description: "组件预览合成数据，非真实选路证据", enabled: true, members: [member("preview-fast"), member("preview-strong")], default_member: member("preview-strong"), rules: [{ id: "polish", name: "文字润色", match_mode: "any", conditions: [{ type: "keywords", keywords: ["润色"] }], target: member("preview-fast"), fallback_members: [] }], default_fallbacks: [], on_no_match: "default", classifier: { enabled: true, model: member("preview-fast"), mode: "after_rules", timeout_ms: 3000, max_input_chars: 2000, on_error: "fallback_to_rules_or_default", include_member_responsibilities: true } }],
};
runtime.route_groups.push({ ...structuredClone(runtime.route_groups[0]), id: "disabled", name: "已停用组", enabled: false });
let disk = structuredClone(runtime);
disk.models.push({ ...structuredClone(runtime.models[0]), id: "draft-only-model" });
const status: GatewayStatus = { running: true, listen_addr: "127.0.0.1:18787", configured_listen: "127.0.0.1:18787", responses_enabled: true, messages_enabled: true, mode_override: "auto", auto_route_target: "auto", uptime_secs: 120, last_error: null };
const calls: Array<{ command: string; args: unknown }> = [];
Object.assign(window, { __runtimePreview: { calls, get runtime() { return runtime; }, get disk() { return disk; }, get status() { return status; } } });
const metrics = Object.fromEntries(["total_requests", "completed_requests", "failed_requests", "rejected_requests", "cancelled_requests", "flash_requests", "flagship_requests", "total_input_tokens", "total_output_tokens", "unknown_usage_requests", "no_pricing_requests", "total_actual_cost_usd", "total_estimated_cost_usd", "comparable_requests", "comparable_actual_cost_usd", "baseline_flagship_cost_usd", "estimated_savings_usd"].map(key => [key, 0]));
mockIPC((command, args) => {
  calls.push({ command, args });
  switch (command) {
    case "get_config": return { config: structuredClone(runtime), draft_config: structuredClone(disk), has_unapplied_changes: JSON.stringify(runtime) !== JSON.stringify(disk), draft_error: null, config_path: "synthetic-preview/config.toml", load_warning: null };
    case "get_gateway_status": return { ...status };
    case "list_secret_statuses": return [];
    case "get_metrics_summary": return { ...metrics, estimated_savings_pct: null, cost_has_unknowns: false };
    case "get_recent_requests": return [];
    case "get_mock_demo_status": return { active: false, mock_upstream_addr: null, demo_token_hint: null };
    case "get_app_settings": return { theme: "light", close_to_tray: true, autostart_gateway: false };
    case "set_runtime_auto_route_target": status.auto_route_target = args!.target as string; return { ...status };
    case "set_runtime_mode_override": status.mode_override = args!.mode as GatewayStatus["mode_override"]; return { ...status };
    case "save_config_draft": disk = structuredClone(args!.config as Config); return { ...status };
    case "save_and_reload_config": runtime = structuredClone(args!.config as Config); disk = structuredClone(runtime); return { status: { ...status }, warnings: [] };
    case "validate_config": return { valid: true, warnings: [], error: null };
    case "load_client_access": return { detections: [], snippets: [] };
    case "preview_route_decision": {
      const input = args!.input as { requested_model: string };
      const target = input.requested_model === "auto" ? status.auto_route_target : input.requested_model;
      return { ok: true, resolved_alias: target.startsWith("route/") ? null : target, target_tier: "flash", selected_model: "preview-fast", selected_provider: "preview-provider", reason_code: target.startsWith("route/") ? "group:work:polish" : "narrow_task", estimated_cost_usd: null, error_message: null, route_group: target.startsWith("route/") ? "work" : null, matched_rule: target.startsWith("route/") ? "polish" : null, classifier_notice: target.startsWith("route/") ? "当前为离线确定性预演，未调用运行时 LLM 分类器" : null };
    }
    default: throw new Error(`Preview does not implement IPC: ${command}`);
  }
}, { shouldMockEvents: true });
createRoot(document.getElementById("root")!).render(<><div role="note" className="border-b border-amber-300 bg-amber-50 px-4 py-2 text-xs text-amber-900">隔离组件预览：合成数据 + mock IPC，不是原生桌面、Rust 选路或文件落盘证据。</div><App /></>);
