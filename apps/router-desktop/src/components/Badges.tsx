import type { Protocol, Tier } from "../lib/types";

export function TierBadge({ tier }: { tier: Tier | null | undefined }) {
  if (!tier) {
    return (
      <span className="inline-flex shrink-0 items-center whitespace-nowrap rounded-full bg-black/[0.05] px-2 py-0.5 text-[11px] font-medium text-slate-500 dark:bg-white/[0.08] dark:text-slate-400">
        —
      </span>
    );
  }
  if (tier === "flash") {
    return (
      <span className="inline-flex shrink-0 items-center whitespace-nowrap rounded-full bg-emerald-500/12 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
        轻量
      </span>
    );
  }
  return (
    <span className="inline-flex shrink-0 items-center whitespace-nowrap rounded-full bg-[#5856d6]/12 px-2 py-0.5 text-[11px] font-medium text-[#5856d6] dark:text-[#a5a3ff]">
      旗舰
    </span>
  );
}

export function ProtocolBadge({ protocol }: { protocol: Protocol }) {
  if (protocol === "responses") {
    return (
      <span className="inline-flex shrink-0 items-center whitespace-nowrap rounded-full bg-[#007aff]/10 px-2 py-0.5 font-mono text-[11px] font-medium text-[#007aff] dark:text-[#64d2ff]">
        Responses
      </span>
    );
  }
  return (
    <span className="inline-flex shrink-0 items-center whitespace-nowrap rounded-full bg-amber-500/12 px-2 py-0.5 font-mono text-[11px] font-medium text-amber-700 dark:text-amber-300">
      Messages
    </span>
  );
}

export function StatusBadge({ status }: { status: string }) {
  const styles =
    status === "completed"
      ? "bg-emerald-500/12 text-emerald-700 dark:text-emerald-300"
      : status === "cancelled"
        ? "bg-slate-500/12 text-slate-600 dark:text-slate-300"
        : status === "rejected"
          ? "bg-amber-500/12 text-amber-700 dark:text-amber-300"
          : "bg-rose-500/12 text-rose-700 dark:text-rose-300";

  const label =
    status === "completed"
      ? "成功"
      : status === "cancelled"
        ? "已取消"
        : status === "rejected"
          ? "已拦截"
          : status;

  return (
    <span
      className={`inline-flex shrink-0 items-center whitespace-nowrap rounded-full px-2 py-0.5 text-[11px] font-medium ${styles}`}
    >
      {label}
    </span>
  );
}

export function formatUsd(val: number | null | undefined): string {
  if (val === null || val === undefined || Number.isNaN(val)) return "未知";
  if (val === 0) return "$0.0000";
  if (val < 0.0001) return `$${val.toFixed(6)}`;
  return `$${val.toFixed(4)}`;
}

export function formatTime(ms: number): string {
  const d = new Date(ms);
  return d.toLocaleTimeString("zh-CN", {
    hour12: false,
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}
