import { useEffect, useRef, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  Trash2,
  X,
} from "lucide-react";
import { ActionObjectEditor, blankPattern } from "./EvidenceEditor";
import { broadHardRuleWarning } from "../../lib/hybridValidation";
import type {
  ModelConfig,
  RouteCondition,
  RouteMember,
  RouteRule,
} from "../../lib/types";

const inputClass =
  "w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 text-xs outline-none focus:border-blue-500 dark:border-slate-700 dark:bg-slate-950";
const selectClass =
  "rounded-md border border-slate-200 bg-white px-2.5 py-1.5 text-xs dark:border-slate-700 dark:bg-slate-800";

function memberKey(member: RouteMember): string {
  return `${member.provider}::${member.id}`;
}

function memberLabel(member: RouteMember, models: ModelConfig[]): string {
  const model = models.find(
    (item) => item.provider === member.provider && item.id === member.id,
  );
  return model ? `${model.id} · ${model.provider}` : `${member.id} · ${member.provider}`;
}

function blankCondition(type: RouteCondition["type"]): RouteCondition {
  if (type === "action_object") return { type, pattern: blankPattern() };
  if (type === "keywords") return { type, keywords: [""] };
  if (type === "input_length") return { type, min: null, max: null };
  if (type === "difficulty") return { type, difficulty: "simple" };
  return { type } as RouteCondition;
}

export function RouteMemberSelect({
  value,
  members,
  models,
  onChange,
}: {
  value: RouteMember;
  members: RouteMember[];
  models: ModelConfig[];
  onChange: (member: RouteMember) => void;
}) {
  return (
    <select
      value={memberKey(value)}
      onChange={(event) => {
        const selected = members.find((member) => memberKey(member) === event.target.value);
        if (selected) onChange(selected);
      }}
      className={selectClass}
    >
      {!members.some((member) => memberKey(member) === memberKey(value)) && (
        <option value={memberKey(value)} disabled>
          （已移出组成员：{value.provider}/{value.id}，请重新选择）
        </option>
      )}
      {members.map((member) => (
        <option key={memberKey(member)} value={memberKey(member)}>
          {memberLabel(member, models)}
        </option>
      ))}
    </select>
  );
}

export function FallbackMemberEditor({
  primary, value, members, models, label, onChange,
}: {
  primary: RouteMember;
  value: RouteMember[];
  members: RouteMember[];
  models: ModelConfig[];
  label: string;
  onChange: (members: RouteMember[]) => void;
}) {
  const available = members.filter((member) => memberKey(member) !== memberKey(primary)
    && !value.some((item) => memberKey(item) === memberKey(member)));
  const move = (index: number, direction: -1 | 1) => {
    const next = [...value];
    [next[index], next[index + direction]] = [next[index + direction], next[index]];
    onChange(next);
  };
  return <div className="space-y-2 text-xs" aria-label={label}>
    <div className="text-slate-500">{label}（按顺序，最多 8 个）</div>
    {value.map((member, index) => <div key={memberKey(member)} className="flex flex-wrap items-center gap-2">
      <span className="text-slate-400">{index + 1}.</span>
      <RouteMemberSelect value={member} members={[member, ...available]} models={models}
        onChange={(next) => onChange(value.map((item, i) => i === index ? next : item))} />
      <button type="button" title={`${label}上移 ${index + 1}`} disabled={index === 0}
        onClick={() => move(index, -1)} className="rounded border p-1 disabled:opacity-30 dark:border-slate-700"><ArrowUp className="h-3.5 w-3.5" /></button>
      <button type="button" title={`${label}下移 ${index + 1}`} disabled={index === value.length - 1}
        onClick={() => move(index, 1)} className="rounded border p-1 disabled:opacity-30 dark:border-slate-700"><ArrowDown className="h-3.5 w-3.5" /></button>
      <button type="button" title={`${label}删除 ${index + 1}`} onClick={() => onChange(value.filter((_, i) => i !== index))}
        className="rounded p-1 text-rose-600"><Trash2 className="h-3.5 w-3.5" /></button>
    </div>)}
    <button type="button" disabled={!available.length || value.length >= 8}
      onClick={() => onChange([...value, available[0]])}
      className="text-blue-600 disabled:text-slate-400 dark:text-blue-400">+ 添加{label}</button>
  </div>;
}

function KeywordInput({
  keywords,
  onChange,
}: {
  keywords: string[];
  onChange: (keywords: string[]) => void;
}) {
  const [text, setText] = useState(() => keywords.join(", "));
  const published = useRef(JSON.stringify(keywords));
  const signature = JSON.stringify(keywords);
  useEffect(() => {
    // External edits (AI adoption, rule reorder, group switch) replace the draft;
    // our own normalized updates must not eat spaces/commas while typing.
    if (signature !== published.current) {
      setText(keywords.join(", "));
      published.current = signature;
    }
  }, [signature, keywords]);
  return (
    <input
      value={text}
      onChange={(event) => {
        const raw = event.target.value;
        setText(raw);
        const words = raw.split(/[,，]/).map((word) => word.trim());
        while (words.length && !words[words.length - 1]) words.pop();
        published.current = JSON.stringify(words);
        onChange(words);
      }}
      placeholder="例如：code review, unit test，修复"
      className={`min-w-[220px] flex-1 ${inputClass}`}
    />
  );
}

function ConditionEditor({
  condition,
  onChange,
  onRemove,
  hybrid,
}: {
  hybrid: boolean;
  condition: RouteCondition;
  onChange: (condition: RouteCondition) => void;
  onRemove: () => void;
}) {
  return (
    <div className="flex flex-wrap items-center gap-2 rounded-lg border border-slate-200 bg-slate-50 p-2 dark:border-slate-700 dark:bg-slate-950/50">
      <select
        value={condition.type}
        onChange={(event) =>
          onChange(blankCondition(event.target.value as RouteCondition["type"]))
        }
        className={selectClass}
      >
        <option value="keywords">多语言关键词</option>
        {hybrid && <option value="action_object">动作与交付物组合</option>}
        <option value="has_images">含图片</option>
        <option value="input_length">输入长度区间</option>
        <option value="tool_error">工具报错信号</option>
        <option value="structured_output">需要结构化输出</option>
        <option value="difficulty">基础难度分类</option>
      </select>
      {condition.type === "keywords" && (
        <KeywordInput
          keywords={condition.keywords}
          onChange={(keywords) => onChange({ type: "keywords", keywords })}
        />
      )}
      {condition.type === "action_object" && <ActionObjectEditor value={condition.pattern} onChange={(pattern) => onChange({ type: "action_object", pattern })} />}
      {condition.type === "difficulty" && (
        <select
          aria-label="难度分类"
          value={condition.difficulty}
          onChange={(event) =>
            onChange({ type: "difficulty", difficulty: event.target.value as "simple" | "complex" })
          }
          className={selectClass}
        >
          <option value="simple">简单（对应 Flash）</option>
          <option value="complex">复杂（对应旗舰）</option>
        </select>
      )}
      {condition.type === "input_length" && (
        <div className="flex items-center gap-1 text-xs">
          <input
            type="number"
            min={0}
            value={condition.min ?? ""}
            placeholder="最小"
            onChange={(event) =>
              onChange({
                ...condition,
                min: event.target.value === "" ? null : Number(event.target.value),
              })
            }
            className={`w-24 ${inputClass}`}
          />
          <span className="text-slate-400">至</span>
          <input
            type="number"
            min={0}
            value={condition.max ?? ""}
            placeholder="最大"
            onChange={(event) =>
              onChange({
                ...condition,
                max: event.target.value === "" ? null : Number(event.target.value),
              })
            }
            className={`w-24 ${inputClass}`}
          />
          <span className="text-slate-500">字符</span>
        </div>
      )}
      {condition.type !== "keywords" && condition.type !== "action_object" && condition.type !== "input_length" && condition.type !== "difficulty" && (
        <span className="text-xs text-slate-500">请求信号满足时成立</span>
      )}
      <button
        type="button"
        onClick={onRemove}
        title="删除条件"
        className="ml-auto rounded p-1 text-slate-400 hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/40"
      >
        <X className="h-3.5 w-3.5" />
      </button>
    </div>
  );
}

export function RuleEditor({
  rule,
  index,
  total,
  models,
  members,
  allowFallback,
  hybrid = false,
  onChange,
  onMove,
  onRemove,
}: {
  rule: RouteRule;
  index: number;
  total: number;
  models: ModelConfig[];
  members: RouteMember[];
  allowFallback: boolean;
  hybrid?: boolean;
  onChange: (rule: RouteRule) => void;
  onMove: (direction: -1 | 1) => void;
  onRemove: () => void;
}) {
  return (
    <div className="space-y-3 rounded-xl border border-slate-200 p-3 dark:border-slate-700">
      <div className="flex flex-wrap items-center gap-2">
        <span className="flex h-6 w-6 items-center justify-center rounded-full bg-blue-100 text-[11px] font-semibold text-blue-700 dark:bg-blue-950 dark:text-blue-300">
          {index + 1}
        </span>
        <input
          value={rule.id}
          onChange={(event) => onChange({ ...rule, id: event.target.value })}
          placeholder="规则 ID"
          className={`w-32 font-mono ${inputClass}`}
        />
        <input
          value={rule.name}
          onChange={(event) => onChange({ ...rule, name: event.target.value })}
          placeholder="规则名称"
          className={`min-w-[140px] flex-1 ${inputClass}`}
        />
        <span className="text-xs text-slate-500">条件</span>
        <select
          value={rule.match_mode}
          onChange={(event) =>
            onChange({ ...rule, match_mode: event.target.value as "any" | "all" })
          }
          className={selectClass}
        >
          <option value="any">任一满足</option>
          <option value="all">全部满足</option>
        </select>
        <span className="text-xs text-slate-500">→</span>
        <RouteMemberSelect
          value={rule.target}
          members={members}
          models={models}
          onChange={(target) => onChange({ ...rule, target,
            fallback_members: rule.fallback_members?.filter((member) => memberKey(member) !== memberKey(target)),
          })}
        />
        <button
          type="button"
          onClick={() => onMove(-1)}
          disabled={index === 0}
          className="rounded border border-slate-200 p-1 text-slate-500 disabled:opacity-30 dark:border-slate-700"
          title="规则上移"
        >
          <ArrowUp className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          onClick={() => onMove(1)}
          disabled={index === total - 1}
          className="rounded border border-slate-200 p-1 text-slate-500 disabled:opacity-30 dark:border-slate-700"
          title="规则下移"
        >
          <ArrowDown className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          onClick={onRemove}
          className="rounded p-1 text-slate-400 hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-950/40"
          title="删除规则"
        >
          <Trash2 className="h-3.5 w-3.5" />
        </button>
      </div>
      {hybrid && broadHardRuleWarning(rule) && <p role="alert" className="text-xs text-amber-700 dark:text-amber-300">孤立“写 / 分析 / 快速”等泛词会抢走其他职责的请求。请改为明确短语、动作与交付物组合或职责证据，不要用泛词强制分流。</p>}
      {allowFallback && <FallbackMemberEditor primary={rule.target} value={rule.fallback_members ?? []}
        members={members} models={models} label={`规则 ${index + 1} 备选成员`}
        onChange={(fallback_members) => onChange({ ...rule, fallback_members })} />}
      <div className="space-y-2 pl-8">
        {rule.conditions.map((condition, conditionIndex) => (
          <ConditionEditor
            key={conditionIndex}
            condition={condition}
            hybrid={hybrid}
            onChange={(next) =>
              onChange({
                ...rule,
                conditions: rule.conditions.map((item, i) =>
                  i === conditionIndex ? next : item,
                ),
              })
            }
            onRemove={() =>
              onChange({
                ...rule,
                conditions: rule.conditions.filter((_, i) => i !== conditionIndex),
              })
            }
          />
        ))}
        <button
          type="button"
          onClick={() =>
            onChange({
              ...rule,
              conditions: [...rule.conditions, blankCondition("keywords")],
            })
          }
          className="text-xs font-medium text-blue-600 hover:text-blue-700 dark:text-blue-400"
        >
          + 添加条件
        </button>
      </div>
    </div>
  );
}
