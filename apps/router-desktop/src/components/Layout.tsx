import { useState, type ReactNode } from "react";
import {
  Activity,
  Check,
  Copy,
  FlaskConical,
  LayoutDashboard,
  Moon,
  Play,
  Plug,
  Route,
  Server,
  Settings,
  Square,
  Sun,
} from "lucide-react";
import type {
  AppSettings,
  GatewayStatus,
  MockDemoStatus,
} from "../lib/types";

export type NavTab =
  | "dashboard"
  | "providers"
  | "traffic"
  | "clients"
  | "settings"
  | "smart-routes";

interface LayoutProps {
  activeTab: NavTab;
  onSelectTab: (tab: NavTab) => void;
  status: GatewayStatus;
  mockStatus: MockDemoStatus;
  theme: AppSettings["theme"];
  onToggleTheme: () => void;
  onToggleGateway: () => void;
  gatewayBusy: boolean;
  children: ReactNode;
}

const NAV_ITEMS: { id: NavTab; label: string; icon: typeof LayoutDashboard }[] =
  [
    { id: "dashboard", label: "总览仪表盘", icon: LayoutDashboard },
    { id: "providers", label: "供应商与模型", icon: Server },
    { id: "traffic", label: "实时路由监控", icon: Activity },
    { id: "clients", label: "客户端接入中心", icon: Plug },
    { id: "settings", label: "规则与系统设置", icon: Settings },
    { id: "smart-routes", label: "自定义智能路由", icon: Route },
  ];

export function Layout({
  activeTab,
  onSelectTab,
  status,
  mockStatus,
  theme,
  onToggleTheme,
  onToggleGateway,
  gatewayBusy,
  children,
}: LayoutProps) {
  const [copiedAddr, setCopiedAddr] = useState(false);

  const effectiveAddr = status.listen_addr ?? status.configured_listen;
  const fullUrl = `http://${effectiveAddr}`;

  const handleCopyAddr = async () => {
    try {
      await navigator.clipboard.writeText(fullUrl);
      setCopiedAddr(true);
      setTimeout(() => setCopiedAddr(false), 1800);
    } catch {
      // ignore clipboard errors
    }
  };

  const indicatorColor = status.last_error
    ? "bg-rose-500"
    : status.running
      ? "bg-emerald-500"
      : "bg-slate-400";

  const modeBadge = status.auto_route_target && status.auto_route_target !== "auto"
    ? { text: `auto → ${status.auto_route_target}`, cls: "bg-blue-500/10 text-blue-700 ring-blue-500/20 dark:text-blue-300" }
    : status.mode_override === "force_flash"
      ? {
          text: "临时强制 Flash",
          cls: "bg-amber-500/15 text-amber-700 ring-amber-500/30 dark:text-amber-300",
        }
      : status.mode_override === "force_flagship"
        ? {
            text: "临时强制旗舰",
            cls: "bg-amber-500/15 text-amber-700 ring-amber-500/30 dark:text-amber-300",
          }
        : {
            text: "自动路由 (auto)",
            cls: "bg-blue-500/10 text-blue-700 ring-blue-500/20 dark:text-blue-300",
          };

  return (
    <div className="flex h-screen w-screen overflow-hidden bg-slate-50 text-slate-900 dark:bg-slate-950 dark:text-slate-100">
      {/* Left Navigation Sidebar */}
      <aside className="flex w-56 shrink-0 flex-col border-r border-slate-200 bg-white dark:border-slate-800 dark:bg-slate-900">
        <div className="flex h-14 items-center gap-2.5 border-b border-slate-200 px-4 dark:border-slate-800">
          <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-gradient-to-br from-blue-600 to-cyan-500 text-sm font-bold text-white shadow-sm">
            MR
          </div>
          <div className="min-w-0">
            <div className="truncate text-sm font-semibold tracking-tight">
              Model Router
            </div>
            <div className="text-[11px] text-slate-500 dark:text-slate-400">
              V2 桌面路由网关
            </div>
          </div>
        </div>

        <nav className="flex-1 space-y-1 p-2.5">
          {NAV_ITEMS.map((item) => {
            const Icon = item.icon;
            const active = activeTab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => onSelectTab(item.id)}
                className={`flex w-full items-center gap-2.5 rounded-lg px-3 py-2 text-left text-sm font-medium transition-colors ${
                  active
                    ? "bg-blue-600 text-white shadow-sm"
                    : "text-slate-600 hover:bg-slate-100 hover:text-slate-900 dark:text-slate-300 dark:hover:bg-slate-800 dark:hover:text-white"
                }`}
              >
                <Icon className="h-4 w-4 shrink-0" />
                <span className="truncate">{item.label}</span>
              </button>
            );
          })}
        </nav>

        <div className="border-t border-slate-200 p-3 dark:border-slate-800">
          <button
            type="button"
            onClick={onToggleTheme}
            className="flex w-full items-center justify-between rounded-lg border border-slate-200 px-3 py-1.5 text-xs font-medium text-slate-600 hover:bg-slate-50 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            <span className="flex items-center gap-2">
              {theme === "dark" ? (
                <Moon className="h-3.5 w-3.5" />
              ) : (
                <Sun className="h-3.5 w-3.5" />
              )}
              主题：{theme === "system" ? "跟随系统" : theme === "dark" ? "深色" : "浅色"}
            </span>
          </button>
          <div className="mt-2 flex items-center justify-between px-1 text-[11px] text-slate-400">
            <span>仅绑定本机回环</span>
            <span className="tabular-nums">v0.2.0</span>
          </div>
        </div>
      </aside>

      {/* Main Content Area */}
      <div className="flex min-w-0 flex-1 flex-col">
        {/* Persistent Top Status Bar */}
        <header className="flex h-14 shrink-0 items-center justify-between border-b border-slate-200 bg-white px-5 dark:border-slate-800 dark:bg-slate-900">
          <div className="flex items-center gap-3">
            <div className="flex items-center gap-2">
              <span className="relative flex h-2.5 w-2.5">
                {status.running && !status.last_error && (
                  <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-emerald-400 opacity-75" />
                )}
                <span
                  className={`relative inline-flex h-2.5 w-2.5 rounded-full ${indicatorColor}`}
                />
              </span>
              <span className="text-sm font-semibold">
                {status.running
                  ? "网关运行中"
                  : status.last_error
                    ? "启动异常"
                    : "网关已停止"}
              </span>
            </div>

            <div className="flex items-center gap-1 rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1 font-mono text-xs tabular-nums text-slate-700 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200">
              <span>{fullUrl}</span>
              <button
                type="button"
                onClick={handleCopyAddr}
                title="一键复制网关地址"
                className="ml-1 rounded p-0.5 text-slate-400 hover:bg-slate-200 hover:text-slate-700 dark:hover:bg-slate-700 dark:hover:text-slate-200"
              >
                {copiedAddr ? (
                  <Check className="h-3.5 w-3.5 text-emerald-500" />
                ) : (
                  <Copy className="h-3.5 w-3.5" />
                )}
              </button>
            </div>

            <span
              className={`inline-flex items-center rounded-md px-2 py-0.5 text-xs font-medium ring-1 ring-inset ${modeBadge.cls}`}
            >
              {modeBadge.text}
            </span>

            {mockStatus.active && (
              <span className="inline-flex items-center gap-1 rounded-md bg-purple-500/15 px-2 py-0.5 text-xs font-medium text-purple-700 ring-1 ring-inset ring-purple-500/30 dark:text-purple-300">
                <FlaskConical className="h-3 w-3" />
                离线模拟模式
              </span>
            )}
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={gatewayBusy}
              onClick={onToggleGateway}
              className={`inline-flex items-center gap-1.5 rounded-lg px-3.5 py-1.5 text-xs font-semibold text-white shadow-sm transition-colors disabled:opacity-60 ${
                status.running
                  ? "bg-rose-600 hover:bg-rose-700"
                  : "bg-emerald-600 hover:bg-emerald-700"
              }`}
            >
              {status.running ? (
                <>
                  <Square className="h-3.5 w-3.5 fill-current" />
                  停止网关
                </>
              ) : (
                <>
                  <Play className="h-3.5 w-3.5 fill-current" />
                  启动网关
                </>
              )}
            </button>
          </div>
        </header>

        {/* Active Page Body */}
        <main className="flex-1 overflow-y-auto p-5">{children}</main>
      </div>
    </div>
  );
}
