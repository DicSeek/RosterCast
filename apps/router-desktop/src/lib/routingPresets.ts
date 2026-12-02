import type {
  Config,
  DifficultyPolicy,
  ProviderSelectionPolicy,
  RoutingConfig,
} from "./types";

export type RoutingPresetId =
  | "balanced_daily"
  | "max_savings"
  | "speed_quality";

export interface RoutingPreset {
  id: RoutingPresetId;
  name: string;
  tag: string;
  summary: string;
  description: string;
  difficulty_policy: DifficultyPolicy;
  provider_selection_policy: ProviderSelectionPolicy;
}

export const ROUTING_PRESETS: RoutingPreset[] = [
  {
    id: "balanced_daily",
    name: "日常均衡",
    tag: "推荐",
    summary: "均衡分流 · 主备顺序 + 故障熔断",
    description:
      "简单问答与润色自动走轻量模型，写代码与复杂排错走旗舰；同档多渠道按配置顺序主备切换，异常或 429 自动冷却切走。",
    difficulty_policy: "balanced",
    provider_selection_policy: "config_order",
  },
  {
    id: "max_savings",
    name: "极致省钱",
    tag: "最省费",
    summary: "轻量优先 · 同档自动选最便宜",
    description:
      "默认尽量走轻量档压低账单，仅在复杂任务、长上下文或工具报错时升级旗舰；同档多渠道优先选实测费用与单价最低的健康节点。",
    difficulty_policy: "cost_first",
    provider_selection_policy: "cheapest",
  },
  {
    id: "speed_quality",
    name: "旗舰极速",
    tag: "重品质",
    summary: "保守优先旗舰 · 同档选最快首字",
    description:
      "拿不准的任务一律交给旗舰保证质量，适合重度编码与关键重构；同档多渠道自动优选首字延迟（TTFT）最低的健康节点。",
    difficulty_policy: "conservative",
    provider_selection_policy: "fastest",
  },
];

export function detectRoutingPreset(
  routing: RoutingConfig | undefined,
): RoutingPreset | null {
  if (!routing) return null;
  const banditMode = routing.bandit?.mode ?? "off";
  if (banditMode !== "off") return null;
  const diff = routing.difficulty_policy ?? "balanced";
  const sel = routing.provider_selection_policy ?? "config_order";
  return (
    ROUTING_PRESETS.find(
      (p) =>
        p.difficulty_policy === diff && p.provider_selection_policy === sel,
    ) ?? null
  );
}

export function applyRoutingPreset(
  config: Config,
  presetId: RoutingPresetId,
): Config {
  const preset = ROUTING_PRESETS.find((p) => p.id === presetId);
  if (!preset) return config;
  return {
    ...config,
    routing: {
      ...config.routing,
      difficulty_policy: preset.difficulty_policy,
      provider_selection_policy: preset.provider_selection_policy,
      bandit: {
        ...(config.routing.bandit ?? { mode: "off" }),
        mode: "off",
      },
    },
  };
}
