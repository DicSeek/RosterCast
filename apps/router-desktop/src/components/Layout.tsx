import { useState, type ReactNode } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  Activity,
  Check,
  Copy,
  FlaskConical,
  LayoutDashboard,
  Maximize2,
  Minus,
  Moon,
  Play,
  Plug,
  Route,
  Server,
  Settings,
  Square,
  Sun,
  X,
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
  items: { id: NavTab; label: string; icon: typeof LayoutDashboard; badgeBg: string }[];
}[] = [
  {
    title: "工作台",
    items: [
      { id: "dashboard", label: "总览", icon: LayoutDashboard, badgeBg: "from-[#38bdf8] to-[#2563eb]" },
      { id: "smart-routes", label: "智能路由", icon: Route, badgeBg: "from-[#ff7e5f] to-[#f43f5e]" },
      { id: "traffic", label: "实时流量", icon: Activity, badgeBg: "from-[#34d399] to-[#059669]" },
    ],
  },
  {
    title: "配置",
    items: [
      { id: "providers", label: "模型与供应商", icon: Server, badgeBg: "from-[#a855f7] to-[#6366f1]" },
      { id: "clients", label: "客户端接入", icon: Plug, badgeBg: "from-[#fbbf24] to-[#f97316]" },
      { id: "settings", label: "设置", icon: Settings, badgeBg: "from-[#78716c] to-[#44403c]" },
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
    <div className="flex h-screen w-screen overflow-hidden text-[#1f1b18] dark:text-[#f7f4f0]">
      {/* Left Navigation Sidebar (Warm macOS Sonoma/Sequoia vibrancy) */}
      <aside className="flex w-[236px] shrink-0 flex-col border-r border-white/60 bg-white/55 backdrop-blur-2xl dark:border-white/[0.08] dark:bg-[#1e1b19]/75">
        <div data-tauri-drag-region className="flex h-16 cursor-default select-none items-center gap-3 px-4">
          <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-[11px] bg-gradient-to-br from-[#ff7a45] via-[#f43f5e] to-[#7c3aed] text-white shadow-[0_4px_12px_rgba(244,63,94,0.34),inset_0_1px_0_rgba(255,255,255,0.4)]">
            <svg viewBox="0 0 24 24" className="h-5 w-5" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round">
              <circle cx="6" cy="12" r="2.2" fill="currentColor" stroke="none" />
              <path d="M8.5 12h4.2c1.8 0 2.8-4.5 5.3-4.5" />
              <path d="M8.5 12h4.2c1.8 0 2.8 4.5 5.3 4.5" />
              <circle cx="19" cy="7.5" r="1.7" fill="currentColor" stroke="none" />
              <circle cx="19" cy="16.5" r="1.7" fill="currentColor" stroke="none" />
            </svg>
          </div>
          <div className="min-w-0">
            <div className="truncate text-[15px] font-semibold tracking-tight">
              RosterCast
            </div>
            <div className="text-[11px] text-stone-500 dark:text-stone-400">
              本地智能路由
            </div>
          </div>
        </div>

        <nav className="flex-1 space-y-5 px-3 py-2">
          {NAV_GROUPS.map((group) => (
            <div key={group.title} className="space-y-1">
              <div className="px-2.5 pb-1 text-[11px] font-semibold tracking-wider text-stone-400 dark:text-stone-500">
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
                    className={`flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left text-[13px] font-medium transition-all ${
                      active
                        ? "bg-white/95 text-[#1f1b18] shadow-[0_2px_8px_rgba(120,78,44,0.08)] ring-1 ring-black/[0.04] dark:bg-white/[0.13] dark:text-white dark:ring-white/[0.08] dark:shadow-none"
                        : "text-stone-600 hover:bg-white/55 hover:text-[#1f1b18] dark:text-stone-300 dark:hover:bg-white/[0.06] dark:hover:text-white"
                    }`}
                  >
                    <span className={`flex h-6 w-6 shrink-0 items-center justify-center rounded-[7px] bg-gradient-to-br ${item.badgeBg} text-white shadow-[0_2px_5px_rgba(0,0,0,0.14),inset_0_1px_0_rgba(255,255,255,0.3)]`}>
                      <Icon className="h-3.5 w-3.5" />
                    </span>
                    <span className="truncate">{item.label}</span>
                  </button>
                );
              })}
            </div>
          ))}
        </nav>

        <div className="border-t border-black/[0.05] p-3 dark:border-white/[0.08]">
          <button
            type="button"
            onClick={onToggleTheme}
            className="flex w-full items-center justify-between rounded-xl border border-white/70 bg-white/60 px-3 py-1.5 text-xs font-medium text-stone-600 transition-all hover:bg-white/90 dark:border-white/[0.08] dark:bg-white/[0.05] dark:text-stone-300 dark:hover:bg-white/[0.1]"
          >
            <span className="flex items-center gap-2">
              {theme === "dark" ? (
                <Moon className="h-3.5 w-3.5 text-amber-400" />
              ) : (
                <Sun className="h-3.5 w-3.5 text-orange-500" />
              )}
              外观：{theme === "system" ? "跟随系统" : theme === "dark" ? "深色" : "浅色"}
            </span>
          </button>
          <div className="mt-2.5 flex items-center justify-between px-1 text-[11px] text-stone-400">
            <span>仅本机运行</span>
            <span className="tabular-nums">v0.3.1</span>
          </div>
        </div>
      </aside>

      {/* Main Content Area */}
      <div className="flex min-w-0 flex-1 flex-col">
        {/* Persistent Top Status Bar (draggable custom titlebar) */}
        <header data-tauri-drag-region className="flex h-14 shrink-0 select-none items-center justify-between border-b border-white/60 bg-white/50 pl-6 pr-3 backdrop-blur-2xl dark:border-white/[0.08] dark:bg-[#1e1b19]/70">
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

          <div className="flex items-center gap-3">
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

            <div className="ml-1 flex items-center gap-1 border-l border-black/[0.08] pl-2.5 dark:border-white/[0.1]">
              <button
                type="button"
                title="最小化"
                aria-label="最小化窗口"
                onClick={() => void getCurrentWindow().minimize().catch(() => {})}
                className="flex h-7 w-7 items-center justify-center rounded-lg text-stone-500 transition-colors hover:bg-black/[0.06] hover:text-stone-800 dark:text-stone-400 dark:hover:bg-white/[0.1] dark:hover:text-white"
              >
                <Minus className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                title="最大化 / 还原"
                aria-label="最大化或还原窗口"
                onClick={() => void getCurrentWindow().toggleMaximize().catch(() => {})}
                className="flex h-7 w-7 items-center justify-center rounded-lg text-stone-500 transition-colors hover:bg-black/[0.06] hover:text-stone-800 dark:text-stone-400 dark:hover:bg-white/[0.1] dark:hover:text-white"
              >
                <Maximize2 className="h-3 w-3" />
              </button>
              <button
                type="button"
                title="关闭"
                aria-label="关闭窗口"
                onClick={() => void getCurrentWindow().close().catch(() => {})}
                className="flex h-7 w-7 items-center justify-center rounded-lg text-stone-500 transition-colors hover:bg-rose-500 hover:text-white dark:text-stone-400 dark:hover:bg-rose-500 dark:hover:text-white"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          </div>
        </header>

        {/* Active Page Body */}
        <main className="flex-1 overflow-y-auto px-6 py-6">{children}</main>
      </div>
    </div>
  );
}
