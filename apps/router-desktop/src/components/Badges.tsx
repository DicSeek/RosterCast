import type { Protocol, Tier } from "../lib/types";

export function TierBadge({ tier }: { tier: Tier | null | undefined }) {
  if (!tier) {
    return (
      <span className="inline-flex items-center rounded-md bg-slate-100 px-2 py-0.5 text-xs font-medium text-slate-600 dark:bg-slate-800 dark:text-slate-400">
        —
      </span>
    );
  }
  if (tier === "flash") {
    return (
      <span className="inline-flex items-center rounded-md bg-emerald-500/15 px-2 py-0.5 text-xs font-semibold text-emerald-700 ring-1 ring-inset ring-emerald-500/30 dark:text-emerald-300">
        Flash
      </span>
    );
  }
  return (
    <span className="inline-flex items-center rounded-md bg-indigo-500/15 px-2 py-0.5 text-xs font-semibold text-indigo-700 ring-1 ring-inset ring-indigo-500/30 dark:text-indigo-300">
      旗舰
    </span>
  );
}

export function ProtocolBadge({ protocol }: { protocol: Protocol }) {
  if (protocol === "responses") {
    return (
      <span className="inline-flex items-center rounded bg-sky-500/15 px-1.5 py-0.5 font-mono text-[11px] font-medium text-sky-700 dark:text-sky-300">
        Responses
      </span>
    );
  }
  return (
    <span className="inline-flex items-center rounded bg-amber-500/15 px-1.5 py-0.5 font-mono text-[11px] font-medium text-amber-700 dark:text-amber-300">
      Messages
    </span>
  );
}

export function StatusBadge({ status }: { status: string }) {
  const styles =
    status === "completed"
      ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
      : status === "cancelled"
        ? "bg-slate-500/15 text-slate-700 dark:text-slate-300"
        : status === "rejected"
          ? "bg-amber-500/15 text-amber-700 dark:text-amber-300"
          : "bg-rose-500/15 text-rose-700 dark:text-rose-300";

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
      className={`inline-flex items-center rounded-md px-2 py-0.5 text-xs font-medium ${styles}`}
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
