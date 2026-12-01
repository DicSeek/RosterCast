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

const NAV_GROUPS: {
  title: string;
  items: { id: NavTab; label: string; icon: typeof LayoutDashboard }[];
}[] = [
  {
    title: "工作台",
    items: [
      { id: "dashboard", label: "总览", icon: LayoutDashboard },
      { id: "smart-routes", label: "智能路由", icon: Route },
      { id: "traffic", label: "实时流量", icon: Activity },
    ],
  },
  {
    title: "配置",
    items: [
      { id: "providers", label: "模型与供应商", icon: Server },
      { id: "clients", label: "客户端接入", icon: Plug },
      { id: "settings", label: "设置", icon: Settings },
    ],
  },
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
    ? { text: `路由组 · ${status.auto_route_target.replace(/^route\//, "")}`, cls: "bg-[#007aff]/10 text-[#007aff] dark:bg-[#0a84ff]/20 dark:text-[#64d2ff]" }
    : status.mode_override === "force_flash"
      ? {
          text: "临时强制轻量模型",
          cls: "bg-amber-500/12 text-amber-700 dark:text-amber-300",
        }
      : status.mode_override === "force_flagship"
        ? {
            text: "临时强制旗舰模型",
            cls: "bg-amber-500/12 text-amber-700 dark:text-amber-300",
          }
        : {
            text: "自动分流",
            cls: "bg-[#007aff]/10 text-[#007aff] dark:bg-[#0a84ff]/20 dark:text-[#64d2ff]",
          };

  return (
    <div className="flex h-screen w-screen overflow-hidden bg-[#f6f6f8] text-[#1d1d1f] dark:bg-[#141416] dark:text-[#f5f5f7]">
      {/* Left Navigation Sidebar (macOS Sonoma/Sequoia vibrancy style) */}
      <aside className="flex w-[228px] shrink-0 flex-col border-r border-black/[0.06] bg-[#eceef2]/80 backdrop-blur-xl dark:border-white/[0.08] dark:bg-[#1c1c1f]/90">
        <div className="flex h-16 items-center gap-3 px-4">
          <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-[10px] bg-gradient-to-br from-[#0a84ff] via-[#3478f6] to-[#5e5ce6] text-white shadow-[0_3px_10px_rgba(10,132,255,0.32),inset_0_1px_0_rgba(255,255,255,0.35)]">
            <svg viewBox="0 0 24 24" className="h-5 w-5" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round">
              <circle cx="6" cy="12" r="2.2" fill="currentColor" stroke="none" />
              <path d="M8.5 12h4.2c1.8 0 2.8-4.5 5.3-4.5" />
              <path d="M8.5 12h4.2c1.8 0 2.8 4.5 5.3 4.5" />
              <circle cx="19" cy="7.5" r="1.7" fill="currentColor" stroke="none" />
              <circle cx="19" cy="16.5" r="1.7" fill="currentColor" stroke="none" />
            </svg>
          </div>
          <div className="min-w-0">
            <div className="truncate text-[14px] font-semibold tracking-tight">
              RosterCast
            </div>
            <div className="text-[11px] text-slate-500 dark:text-slate-400">
              本地智能路由
            </div>
          </div>
        </div>

        <nav className="flex-1 space-y-4 px-2.5 py-2">
          {NAV_GROUPS.map((group) => (
            <div key={group.title} className="space-y-0.5">
              <div className="px-3 pb-1 text-[11px] font-medium tracking-wide text-slate-400 dark:text-slate-500">
                {group.title}
              </div>
              {group.items.map((item) => {
                const Icon = item.icon;
                const active = activeTab === item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => onSelectTab(item.id)}
                    className={`flex w-full items-center gap-2.5 rounded-xl px-3 py-2 text-left text-[13px] font-medium transition-all ${
                      active
                        ? "bg-white text-[#007aff] shadow-[0_1px_3px_rgba(0,0,0,0.06)] dark:bg-white/[0.12] dark:text-[#64d2ff] dark:shadow-none"
                        : "text-slate-600 hover:bg-black/[0.04] hover:text-[#1d1d1f] dark:text-slate-300 dark:hover:bg-white/[0.06] dark:hover:text-white"
                    }`}
                  >
                    <Icon className="h-4 w-4 shrink-0" />
                    <span className="truncate">{item.label}</span>
                  </button>
                );
              })}
            </div>
          ))}
        </nav>

        <div className="border-t border-black/[0.06] p-3 dark:border-white/[0.08]">
          <button
            type="button"
            onClick={onToggleTheme}
            className="flex w-full items-center justify-between rounded-xl border border-black/[0.07] bg-black/[0.02] px-3 py-1.5 text-xs font-medium text-slate-600 transition-colors hover:bg-black/[0.05] dark:border-white/[0.08] dark:bg-white/[0.04] dark:text-slate-300 dark:hover:bg-white/[0.08]"
          >
            <span className="flex items-center gap-2">
              {theme === "dark" ? (
                <Moon className="h-3.5 w-3.5" />
              ) : (
                <Sun className="h-3.5 w-3.5" />
              )}
              外观：{theme === "system" ? "跟随系统" : theme === "dark" ? "深色" : "浅色"}
            </span>
          </button>
          <div className="mt-2.5 flex items-center justify-between px-1 text-[11px] text-slate-400">
            <span>仅本机运行</span>
            <span className="tabular-nums">v0.2.0</span>
          </div>
        </div>
      </aside>

      {/* Main Content Area */}
      <div className="flex min-w-0 flex-1 flex-col">
        {/* Persistent Top Status Bar */}
        <header className="flex h-14 shrink-0 items-center justify-between border-b border-black/[0.06] bg-white/75 px-6 backdrop-blur-xl dark:border-white/[0.08] dark:bg-[#1c1c1e]/80">
          <div className="flex items-center gap-3">
            <div className="flex items-center gap-2">
              <span className="relative flex h-2.5 w-2.5">
                {status.running && !status.last_error && (
                  <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-emerald-400 opacity-60" />
                )}
                <span
                  className={`relative inline-flex h-2.5 w-2.5 rounded-full ${indicatorColor}`}
                />
              </span>
              <span className="text-[13px] font-semibold">
                {status.running
                  ? "服务运行中"
                  : status.last_error
                    ? "启动异常"
                    : "服务已停止"}
              </span>
            </div>

            <div className="flex items-center gap-1 rounded-full border border-black/[0.07] bg-black/[0.03] px-3 py-1 font-mono text-xs tabular-nums text-slate-700 dark:border-white/[0.09] dark:bg-white/[0.06] dark:text-slate-200">
              <span>{fullUrl}</span>
              <button
                type="button"
                onClick={handleCopyAddr}
                title="复制本机地址"
                className="ml-1 rounded-full p-0.5 text-slate-400 hover:bg-black/[0.06] hover:text-slate-700 dark:hover:bg-white/[0.1] dark:hover:text-slate-200"
              >
                {copiedAddr ? (
                  <Check className="h-3.5 w-3.5 text-emerald-500" />
                ) : (
                  <Copy className="h-3.5 w-3.5" />
                )}
              </button>
            </div>

            <span
              className={`inline-flex items-center rounded-full px-2.5 py-0.5 text-xs font-medium ${modeBadge.cls}`}
            >
              {modeBadge.text}
            </span>

            {mockStatus.active && (
              <span className="inline-flex items-center gap-1 rounded-full bg-purple-500/12 px-2.5 py-0.5 text-xs font-medium text-purple-700 dark:text-purple-300">
                <FlaskConical className="h-3 w-3" />
                演示模式
              </span>
            )}
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={gatewayBusy}
              onClick={onToggleGateway}
              className={`inline-flex items-center gap-1.5 rounded-full px-4 py-1.5 text-xs font-semibold text-white shadow-sm transition-all active:scale-[0.98] disabled:opacity-50 ${
                status.running
                  ? "bg-rose-500 hover:bg-rose-600"
                  : "bg-emerald-500 hover:bg-emerald-600"
              }`}
            >
              {status.running ? (
                <>
                  <Square className="h-3 w-3 fill-current" />
                  停止服务
                </>
              ) : (
                <>
                  <Play className="h-3 w-3 fill-current" />
                  启动服务
                </>
              )}
            </button>
          </div>
        </header>

        {/* Active Page Body */}
        <main className="flex-1 overflow-y-auto px-6 py-6">{children}</main>
      </div>
    </div>
  );
}
