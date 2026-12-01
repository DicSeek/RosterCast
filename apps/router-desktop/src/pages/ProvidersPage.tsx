import { useEffect, useRef, useState } from "react";
import {
  CheckCircle2,
  CloudDownload,
  Plus,
  RefreshCw,
  Save,
  ShieldAlert,
} from "lucide-react";
import { api } from "../lib/tauri";
import { BasicRoutePanel } from "./providers/BasicRoutePanel";
import { ModelTable, modelMatchesFilter, type ModelTestState } from "./providers/ModelTable";
import { ProviderListSection } from "./providers/ProviderListSection";
import { inferModelDefaults, UpstreamModelPicker } from "./providers/UpstreamModelPicker";
import type {
  Config,
  DiscoveredModel,
  ModelConfig,
  ModelAvailabilityResult,
  ProviderConfig,
  SecretStatusItem,
  ValidationResult,
} from "../lib/types";
import { withExplicitBasicRouting } from "../lib/types";

interface ProvidersPageProps {
  config: Config;
  secretStatuses: SecretStatusItem[];
  onSaveDraft: (next: Config) => Promise<void>;
  onSaveConfig: (next: Config) => Promise<void>;
  onRefreshSecrets: () => Promise<void>;
}

export function ProvidersPage({
  config,
  secretStatuses,
  onSaveDraft,
  onSaveConfig,
  onRefreshSecrets,
}: ProvidersPageProps) {
  const [draft, setDraft] = useState<Config>(() =>
    structuredClone(withExplicitBasicRouting(config)),
  );
  const [validation, setValidation] = useState<ValidationResult | null>(null);
  const [saveMsg, setSaveMsg] = useState<{ ok: boolean; text: string } | null>(
    null,
  );
  const [saving, setSaving] = useState<"draft" | "apply" | null>(null);

  // Stable UI keys & per-provider collapsible / inline secret states
  const nextUidRef = useRef(config.providers.length);
  const [providerUids, setProviderUids] = useState<string[]>(() =>
    config.providers.map((_, idx) => `prov-${idx}`),
  );
  const [expandedUids, setExpandedUids] = useState<Record<string, boolean>>({});
  const [pendingKeys, setPendingKeys] = useState<Record<string, string>>({});
  const [revealedKeys, setRevealedKeys] = useState<Record<string, boolean>>({});
  const [secretBusyUid, setSecretBusyUid] = useState<string | null>(null);
  const [secretError, setSecretError] = useState<string | null>(null);
  const [localSecrets, setLocalSecrets] = useState<
    Record<string, SecretStatusItem>
  >({});

  // Collapsible model rows + upstream model discovery states
  const nextModelUidRef = useRef(config.models.length);
  const [modelUids, setModelUids] = useState<string[]>(() =>
    config.models.map((_, idx) => `model-${idx}`),
  );
  const [expandedModelUids, setExpandedModelUids] = useState<
    Record<string, boolean>
  >({});
  const [modelSearch, setModelSearch] = useState("");
  const [modelProviderFilter, setModelProviderFilter] = useState<string>("all");
  const [modelTests, setModelTests] = useState<Record<string, ModelTestState & { context: string }>>({});
  const [batchTesting, setBatchTesting] = useState(false);
  const [secretRevisions, setSecretRevisions] = useState<Record<string, number>>({});
  const testRequests = useRef(new Map<string, { context: string; token: symbol }>());
  const testMounted = useRef(true);
  const batchEpoch = useRef(0);
  const batchRunning = useRef(false);

  const [fetchTargetProvider, setFetchTargetProvider] = useState<string>(
    () => config.providers[0]?.name ?? "",
  );
  const [fetchingModels, setFetchingModels] = useState(false);
  const [fetchError, setFetchError] = useState<string | null>(null);
  const [discoveredByProvider, setDiscoveredByProvider] = useState<
    Record<string, DiscoveredModel[]>
  >({});
  const [pickerProvider, setPickerProvider] = useState<string | null>(null);
  const [pickerSearch, setPickerSearch] = useState("");
  const [pickerVisibility, setPickerVisibility] = useState<
    "all" | "selected" | "hidden"
  >("all");

  const secretMap = new Map<string, SecretStatusItem>(
    secretStatuses.map((s) => [s.key_name, s]),
  );
  for (const [k, v] of Object.entries(localSecrets)) {
    secretMap.set(k, v);
  }

  // The context never enters DOM/logs. Include unsaved keys and credential
  // revisions so edits invalidate both displayed results and in-flight replies.
  const testInputs = draft.models.map((model, index) => {
    const providerIndex = draft.providers.findIndex((p) => p.name === model.provider);
    const provider = draft.providers[providerIndex];
    const inlineKey = pendingKeys[providerUids[providerIndex]]?.trim();
    const context = JSON.stringify([model.id, model.provider, provider, inlineKey,
      provider && secretRevisions[provider.api_key_env], provider && secretMap.get(provider.api_key_env)]);
    return { uid: modelUids[index], model, provider, inlineKey, context };
  });
  const testContexts = useRef<Record<string, string>>({});
  testContexts.current = Object.fromEntries(testInputs.map((input) => [input.uid, input.context]));
  const testContextKey = JSON.stringify(testInputs.map(({ uid, context }) => [uid, context]));
  const visibleTestInputs = testInputs.filter(({ model }) => modelMatchesFilter(model, modelSearch, modelProviderFilter));
  const currentModelTests = Object.fromEntries(Object.entries(modelTests)
    .filter(([uid, test]) => test.context === testContexts.current[uid]));

  useEffect(() => {
    setModelTests((previous) => {
      const entries = Object.entries(previous).filter(([uid, test]) => test.context === testContexts.current[uid]);
      return entries.length === Object.keys(previous).length ? previous : Object.fromEntries(entries);
    });
    for (const [uid, request] of testRequests.current) {
      if (request.context !== testContexts.current[uid]) testRequests.current.delete(uid);
    }
  }, [testContextKey]);

  useEffect(() => {
    testMounted.current = true;
    return () => {
      testMounted.current = false;
      testRequests.current.clear();
      batchEpoch.current += 1;
    };
  }, []);

  const resetModelTests = () => {
    testRequests.current.clear();
    batchEpoch.current += 1;
    batchRunning.current = false;
    setBatchTesting(false);
    setModelTests({});
  };

  const syncFromProps = () => {
    resetModelTests();
    setDraft(structuredClone(withExplicitBasicRouting(config)));
    nextUidRef.current = config.providers.length;
    setProviderUids(config.providers.map((_, idx) => `prov-${idx}`));
    setExpandedUids({});
    setPendingKeys({});
    setRevealedKeys({});
    setSecretError(null);
    setLocalSecrets({});
    nextModelUidRef.current = config.models.length;
    setModelUids(config.models.map((_, idx) => `model-${idx}`));
    setExpandedModelUids({});
    setFetchError(null);
    setPickerProvider(null);
    setValidation(null);
    setSaveMsg(null);
  };

  // 外部配置变化（保存成功、模拟模式切换等）时同步草稿与 UI 键，
  // 但保留保存/校验反馈，避免用户刚看到的成功提示被清掉。
  useEffect(() => {
    resetModelTests();
    setDraft(structuredClone(withExplicitBasicRouting(config)));
    nextUidRef.current = config.providers.length;
    setProviderUids(config.providers.map((_, idx) => `prov-${idx}`));
    setExpandedUids({});
    setPendingKeys({});
    setRevealedKeys({});
    nextModelUidRef.current = config.models.length;
    setModelUids(config.models.map((_, idx) => `model-${idx}`));
    setExpandedModelUids({});
    setPickerProvider(null);
  }, [config]);

  const handleValidate = async () => {
    setSaveMsg(null);
    const res = await api.validateConfig(draft);
    setValidation(res);
  };

  const commitPendingSecrets = async (targetDraft: Config) => {
    let committedAnySecret = false;
    for (let i = 0; i < targetDraft.providers.length; i++) {
      const p = targetDraft.providers[i];
      const uid = providerUids[i];
      const rawKey = pendingKeys[uid]?.trim();
      if (!rawKey || p.secret_source === "env") continue;

      const saved = await api.setSecret(p.api_key_env, rawKey);
      setSecretRevisions((prev) => ({ ...prev, [p.api_key_env]: (prev[p.api_key_env] ?? 0) + 1 }));
      setLocalSecrets((prev) => ({ ...prev, [p.api_key_env]: saved }));
      setPendingKeys((prev) => {
        const next = { ...prev };
        delete next[uid];
        return next;
      });
      committedAnySecret = true;
    }
    if (committedAnySecret) {
      await onRefreshSecrets();
    }
  };

  const handleSaveDraft = async () => {
    setSaving("draft");
    setSaveMsg(null);
    setSecretError(null);
    setValidation(null);
    try {
      await commitPendingSecrets(draft);
      await onSaveDraft(draft);
      setSaveMsg({
        ok: true,
        text: "配置已保存到本地文件（未触发运行时热重载，可随时继续编辑或点击「应用到网关」）",
      });
    } catch (err) {
      setSaveMsg({
        ok: false,
        text: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setSaving(null);
    }
  };

  const handleApplyConfig = async (overrideDraft?: Config) => {
    const target = overrideDraft ?? draft;
    if (overrideDraft) {
      setDraft(overrideDraft);
    }
    setSaving("apply");
    setSaveMsg(null);
    setSecretError(null);
    try {
      await commitPendingSecrets(target);

      const val = await api.validateConfig(target);
      setValidation(val);
      if (!val.valid) {
        setSaveMsg({
          ok: false,
          text: val.error ?? "配置校验未通过，未应用到运行中网关（可先点「保存配置」保留当前编辑）",
        });
        return;
      }

      await onSaveConfig(target);
      setSaveMsg({ ok: true, text: "配置已校验、保存并热重载应用到网关" });
    } catch (err) {
      setSaveMsg({
        ok: false,
        text: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setSaving(null);
    }
  };

  const handleSaveInlineSecret = async (uid: string, keyName: string) => {
    const val = pendingKeys[uid]?.trim();
    if (!keyName.trim() || !val) return;
    setSecretBusyUid(uid);
    setSecretError(null);
    try {
      const saved = await api.setSecret(keyName.trim(), val);
      setSecretRevisions((prev) => ({ ...prev, [keyName.trim()]: (prev[keyName.trim()] ?? 0) + 1 }));
      setLocalSecrets((prev) => ({ ...prev, [keyName.trim()]: saved }));
      setPendingKeys((prev) => {
        const next = { ...prev };
        delete next[uid];
        return next;
      });
      setRevealedKeys((prev) => ({ ...prev, [uid]: false }));
      await onRefreshSecrets();
    } catch (err) {
      setSecretError(err instanceof Error ? err.message : String(err));
    } finally {
      setSecretBusyUid(null);
    }
  };

  const handleDeleteSecret = async (uid: string, keyName: string) => {
    setSecretBusyUid(uid);
    setSecretError(null);
    try {
      await api.deleteSecret(keyName);
      setSecretRevisions((prev) => ({ ...prev, [keyName.trim()]: (prev[keyName.trim()] ?? 0) + 1 }));
      setLocalSecrets((prev) => {
        const next = { ...prev };
        delete next[keyName];
        return next;
      });
      await onRefreshSecrets();
    } catch (err) {
      setSecretError(err instanceof Error ? err.message : String(err));
    } finally {
      setSecretBusyUid(null);
    }
  };

  const toggleExpandProvider = (uid: string) => {
    setExpandedUids((prev) => ({ ...prev, [uid]: !prev[uid] }));
  };

  const allExpanded =
    providerUids.length > 0 && providerUids.every((uid) => expandedUids[uid]);

  const toggleExpandAllProviders = () => {
    if (allExpanded) {
      setExpandedUids({});
    } else {
      const next: Record<string, boolean> = {};
      for (const uid of providerUids) next[uid] = true;
      setExpandedUids(next);
    }
  };

  const addProvider = () => {
    const idx = draft.providers.length + 1;
    const uid = `prov-${nextUidRef.current++}`;
    const next: ProviderConfig = {
      name: `provider-${idx}`,
      base_url: "https://api.openai.com/v1",
      protocol: "responses",
      api_key_env: `PROVIDER_${idx}_API_KEY`,
      secret_source: "env_or_keyring",
      auth_mode: "bearer",
      allow_insecure_loopback: false,
      default_anthropic_version: null,
      user_agent: null,
    };
    setDraft({ ...draft, providers: [...draft.providers, next] });
    setProviderUids((prev) => [...prev, uid]);
    setExpandedUids((prev) => ({ ...prev, [uid]: true }));
  };

  const hasRouteReferences = (matches: (member: { provider: string; id: string }) => boolean) => {
    const references: string[] = [];
    const basic = draft.routing.basic_routing;
    for (const [tier, members] of [["Flash", basic?.flash ?? []], ["旗舰", basic?.flagship ?? []]] as const) {
      const labels = [...new Set(members.filter(matches).map((member) => `${member.provider}/${member.id}`))];
      if (labels.length) references.push(`基础智能路由·${tier}：${labels.join("、")}`);
    }
    for (const group of draft.route_groups ?? []) {
      const members = [
        ...group.members,
        group.default_member,
        ...(group.default_fallbacks ?? []),
        ...(group.hard_rules ?? []).flatMap((rule) => [rule.target, ...(rule.fallback_members ?? [])]),
        ...(group.roles ?? []).flatMap((role) => [role.target, ...(role.fallback_members ?? [])]),
        ...(group.classifier ? [group.classifier.model] : []),
      ].filter(matches);
      const labels = [...new Set(members.map((member) => `${member.provider}/${member.id}`))];
      if (labels.length) references.push(`自定义「${group.name || group.id}」(route/${group.id})：${labels.join("、")}`);
    }
    if (!references.length) return false;
    setSaveMsg({
      ok: false,
      text: `未执行删除或修改：以下位置仍引用该模型，请先解除引用；配置不会被自动修改：${references.join("；")}`,
    });
    return true;
  };

  const updateProvider = (index: number, patch: Partial<ProviderConfig>) => {
    const oldName = draft.providers[index]?.name;
    if (patch.name !== undefined && patch.name !== oldName
      && hasRouteReferences((member) => member.provider === oldName)) return;
    const providers = draft.providers.map((p, i) =>
      i === index ? { ...p, ...patch } : p,
    );
    let models = draft.models;
    let routing = draft.routing;
    if (
      patch.name !== undefined &&
      oldName !== undefined &&
      patch.name !== oldName
    ) {
      models = draft.models.map((m) =>
        m.provider === oldName ? { ...m, provider: patch.name! } : m,
      );
      // 跨供应商回退目的地按供应商名引用，改名时同步重映射。
      routing = {
        ...draft.routing,
        cross_provider_fallback_destinations:
          draft.routing.cross_provider_fallback_destinations.map((d) =>
            d === oldName ? patch.name! : d,
          ),
      };
      if (fetchTargetProvider === oldName) {
        setFetchTargetProvider(patch.name);
      }
      if (pickerProvider === oldName) {
        setPickerProvider(patch.name);
      }
      if (modelProviderFilter === oldName) {
        setModelProviderFilter(patch.name);
      }
    }
    setDraft({ ...draft, providers, models, routing });
  };

  const removeProvider = (index: number) => {
    const removed = draft.providers[index];
    if (hasRouteReferences((member) => member.provider === removed.name)) return;
    const removedUid = providerUids[index];
    const providers = draft.providers.filter((_, i) => i !== index);
    const keepMask = draft.models.map((m) => m.provider !== removed.name);
    const models = draft.models.filter((_, i) => keepMask[i]);
    // 移除供应商时同步清理指向它的跨供应商回退目的地，避免校验报未知供应商。
    const routing = {
      ...draft.routing,
      cross_provider_fallback_destinations:
        draft.routing.cross_provider_fallback_destinations.filter(
          (d) => d !== removed.name,
        ),
    };
    setDraft({ ...draft, providers, models, routing });
    setModelUids((prev) => prev.filter((_, i) => keepMask[i]));
    setProviderUids((prev) => prev.filter((_, i) => i !== index));
    if (removedUid) {
      setExpandedUids((prev) => {
        const next = { ...prev };
        delete next[removedUid];
        return next;
      });
      setPendingKeys((prev) => {
        const next = { ...prev };
        delete next[removedUid];
        return next;
      });
      setRevealedKeys((prev) => {
        const next = { ...prev };
        delete next[removedUid];
        return next;
      });
    }
  };

  const addModel = () => {
    const activeProvider =
      draft.providers.find((p) => p.name === fetchTargetProvider) ??
      draft.providers[0];
    const uid = `model-${nextModelUidRef.current++}`;
    const next = inferModelDefaults(
      activeProvider,
      `new-model-${draft.models.length + 1}`,
    );
    setDraft({ ...draft, models: [...draft.models, next] });
    setModelUids((prev) => [...prev, uid]);
    setExpandedModelUids((prev) => ({ ...prev, [uid]: true }));
  };

  const updateModel = (index: number, patch: Partial<ModelConfig>) => {
    const old = draft.models[index];
    if (((patch.id !== undefined && patch.id !== old.id)
      || (patch.provider !== undefined && patch.provider !== old.provider))
      && hasRouteReferences((member) => member.provider === old.provider && member.id === old.id)) return;
    const models = draft.models.map((m, i) =>
      i === index ? { ...m, ...patch } : m,
    );
    setDraft({ ...draft, models });
  };

  const removeModel = (index: number) => {
    const removed = draft.models[index];
    if (hasRouteReferences((member) => member.provider === removed.provider && member.id === removed.id)) return;
    const removedUid = modelUids[index];
    setDraft({
      ...draft,
      models: draft.models.filter((_, i) => i !== index),
    });
    setModelUids((prev) => prev.filter((_, i) => i !== index));
    if (removedUid) {
      setExpandedModelUids((prev) => {
        const next = { ...prev };
        delete next[removedUid];
        return next;
      });
    }
  };

  const toggleExpandModel = (uid: string) => {
    setExpandedModelUids((prev) => ({ ...prev, [uid]: !prev[uid] }));
  };

  const testModel = async (input: (typeof testInputs)[number]) => {
    const { uid, context, model, provider, inlineKey } = input;
    if (!testMounted.current || testContexts.current[uid] !== context
      || testRequests.current.get(uid)?.context === context) return;
    const token = Symbol();
    testRequests.current.set(uid, { context, token });
    const isCurrent = () => testMounted.current && testContexts.current[uid] === context
      && testRequests.current.get(uid)?.token === token;
    setModelTests((prev) => ({ ...prev, [uid]: { context, busy: true } }));
    const started = performance.now();
    let result: ModelAvailabilityResult;
    try {
      result = provider
        ? await api.testModelAvailability(provider, model.id, inlineKey)
        : { ok: false, latency_ms: 0, reply_preview: null, message: "所属供应商不存在，请先修正配置" };
    } catch {
      // IPC/transport errors are not trusted to be credential-free.
      result = { ok: false, latency_ms: Math.round(performance.now() - started),
        reply_preview: null, message: "模型测试调用失败，请检查桌面运行环境后重试" };
    }
    if (!isCurrent()) return;
    testRequests.current.delete(uid);
    setModelTests((prev) => ({ ...prev, [uid]: { context, busy: false, result } }));
  };

  const testAllModels = async () => {
    if (batchRunning.current || !visibleTestInputs.length) return;
    batchRunning.current = true;
    setBatchTesting(true);
    const epoch = ++batchEpoch.current;
    // Snapshot the current filter/draft. At most three minimal requests run at
    // once; edited/removed rows are skipped rather than testing obsolete data.
    const queue = [...visibleTestInputs];
    let next = 0;
    const worker = async () => {
      while (testMounted.current && epoch === batchEpoch.current && next < queue.length) {
        await testModel(queue[next++]);
      }
    };
    try {
      await Promise.all(Array.from({ length: Math.min(3, queue.length) }, worker));
    } finally {
      if (testMounted.current && epoch === batchEpoch.current) {
        batchRunning.current = false;
        setBatchTesting(false);
      }
    }
  };

  const handleFetchProviderModels = async (providerName?: string) => {
    const targetName =
      providerName || fetchTargetProvider || draft.providers[0]?.name || "";
    const pIdx = draft.providers.findIndex((p) => p.name === targetName);
    if (pIdx < 0) {
      setFetchError("请先添加一个有效的上游供应商。");
      return;
    }
    const provider = draft.providers[pIdx];
    const pUid = providerUids[pIdx];
    const inlineKey = pUid ? pendingKeys[pUid] : undefined;

    setFetchTargetProvider(provider.name);
    setFetchingModels(true);
    setFetchError(null);
    try {
      const list = await api.fetchProviderModels(provider, inlineKey);
      setDiscoveredByProvider((prev) => ({ ...prev, [provider.name]: list }));
      setPickerProvider(provider.name);
      setPickerSearch("");
      setPickerVisibility("all");
      if (list.length === 0) {
        setFetchError(`供应商 '${provider.name}' 返回了空的模型列表。`);
      }
    } catch (err) {
      setFetchError(err instanceof Error ? err.message : String(err));
    } finally {
      setFetchingModels(false);
    }
  };

  const isModelVisibleInDraft = (providerName: string, modelId: string) =>
    draft.models.some((m) => m.provider === providerName && m.id === modelId);

  const toggleDiscoveredModel = (
    providerName: string,
    item: DiscoveredModel,
  ) => {
    const existingIdx = draft.models.findIndex(
      (m) => m.provider === providerName && m.id === item.id,
    );
    if (existingIdx >= 0) {
      removeModel(existingIdx);
      return;
    }
    const provider = draft.providers.find((p) => p.name === providerName);
    const uid = `model-${nextModelUidRef.current++}`;
    const next = inferModelDefaults(provider, item.id, item);
    setDraft({ ...draft, models: [...draft.models, next] });
    setModelUids((prev) => [...prev, uid]);
  };

  const selectAllFilteredDiscovered = (
    providerName: string,
    items: DiscoveredModel[],
  ) => {
    const provider = draft.providers.find((p) => p.name === providerName);
    const existingIds = new Set(
      draft.models.filter((m) => m.provider === providerName).map((m) => m.id),
    );
    const toAdd: ModelConfig[] = [];
    const toAddUids: string[] = [];
    for (const item of items) {
      if (!existingIds.has(item.id)) {
        toAdd.push(inferModelDefaults(provider, item.id, item));
        toAddUids.push(`model-${nextModelUidRef.current++}`);
        existingIds.add(item.id);
      }
    }
    if (toAdd.length > 0) {
      setDraft({ ...draft, models: [...draft.models, ...toAdd] });
      setModelUids((prev) => [...prev, ...toAddUids]);
    }
  };

  const syncDiscoveredLimits = (
    providerName: string,
    items: DiscoveredModel[],
  ) => {
    const byId = new Map(items.map((item) => [item.id, item]));
    let updatedCount = 0;
    const nextModels = draft.models.map((model) => {
      if (model.provider !== providerName) {
        return model;
      }
      const discovered = byId.get(model.id);
      if (!discovered) {
        return model;
      }
      const nextContext =
        discovered.context_window && discovered.context_window > 0
          ? discovered.context_window
          : model.context_window;
      const nextOutputRaw =
        discovered.max_output_tokens && discovered.max_output_tokens > 0
          ? discovered.max_output_tokens
          : model.max_output_tokens;
      const nextOutput = Math.min(nextOutputRaw, nextContext);
      if (
        nextContext === model.context_window &&
        nextOutput === model.max_output_tokens
      ) {
        return model;
      }
      updatedCount += 1;
      return {
        ...model,
        context_window: nextContext,
        max_output_tokens: nextOutput,
      };
    });
    if (updatedCount > 0) {
      setDraft({ ...draft, models: nextModels });
      setSaveMsg({
        ok: true,
        text: `已同步 ${updatedCount} 个已选模型的上下文/输出上限，请点击保存生效。`,
      });
    } else {
      setSaveMsg({
        ok: true,
        text: "已选模型的上下文与输出上限已是最新，无需更新。",
      });
    }
  };

  const clearProviderModels = (providerName: string) => {
    if (hasRouteReferences((member) => member.provider === providerName)) return;
    const keepMask = draft.models.map((m) => m.provider !== providerName);
    setDraft({
      ...draft,
      models: draft.models.filter((_, i) => keepMask[i]),
    });
    setModelUids((prev) => prev.filter((_, i) => keepMask[i]));
  };

  return (
    <div className="mx-auto max-w-6xl space-y-5">
      {/* Top Action Bar */}
      <div className="space-y-3 rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h1 className="text-base font-semibold">供应商、模型与密钥托管</h1>
            <p className="text-xs text-slate-500 dark:text-slate-400">
              此页读取并编辑磁盘草稿，不代表网关当前已生效配置。「保存配置」只写入草稿；「应用到网关」通过配置及密钥校验后才热重载，其它页面只使用网关快照。
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={syncFromProps}
              className="rounded-lg border border-slate-200 px-3 py-1.5 text-xs font-medium hover:bg-slate-50 dark:border-slate-700 dark:hover:bg-slate-800"
            >
              还原已加载的磁盘草稿
            </button>
            <button
              type="button"
              onClick={handleValidate}
              className="rounded-lg border border-blue-200 bg-blue-50 px-3 py-1.5 text-xs font-semibold text-blue-700 hover:bg-blue-100 dark:border-blue-800 dark:bg-blue-950/50 dark:text-blue-300"
            >
              校验配置（不联网）
            </button>
            <button
              type="button"
              disabled={saving !== null}
              onClick={handleSaveDraft}
              className="inline-flex items-center gap-1.5 rounded-lg border border-emerald-600 bg-emerald-600 px-3.5 py-1.5 text-xs font-semibold text-white hover:bg-emerald-700 disabled:opacity-60"
            >
              <Save className="h-3.5 w-3.5" />
              {saving === "draft" ? "保存中..." : "保存配置"}
            </button>
            <button
              type="button"
              disabled={saving !== null}
              onClick={() => handleApplyConfig()}
              className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 py-1.5 text-xs font-semibold text-white hover:bg-blue-700 disabled:opacity-60"
            >
              <CheckCircle2 className="h-3.5 w-3.5" />
              {saving === "apply" ? "应用中..." : "应用到网关"}
            </button>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-4 border-t border-slate-100 pt-2.5 text-xs dark:border-slate-800">
          <span className="text-slate-500 dark:text-slate-400">
            本地网关入站协议（Responses 需 Responses 上游；Messages 可转发至 Responses；请在基础或自定义路由中选用模型）：
          </span>
          <label className="flex cursor-pointer items-center gap-1.5">
            <input
              type="checkbox"
              checked={draft.server.responses}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  server: { ...draft.server, responses: e.target.checked },
                })
              }
            />
            <span className="font-mono">POST /v1/responses</span>
            <span className="text-slate-400">(OpenAI)</span>
          </label>
          <label className="flex cursor-pointer items-center gap-1.5">
            <input
              type="checkbox"
              checked={draft.server.messages}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  server: { ...draft.server, messages: e.target.checked },
                })
              }
            />
            <span className="font-mono">POST /v1/messages</span>
            <span className="text-slate-400">(Anthropic)</span>
          </label>
        </div>
      </div>

      {/* Validation & Save Feedback */}
      {validation && !validation.valid && (
        <div className="flex items-start justify-between gap-3 rounded-xl border border-rose-300 bg-rose-50 p-3 text-xs text-rose-800 dark:border-rose-800 dark:bg-rose-950/50 dark:text-rose-200">
          <div className="flex items-start gap-2">
            <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0" />
            <div>
              <div className="font-semibold">配置校验未通过（运行中网关未受影响）</div>
              <div className="mt-0.5 font-mono">{validation.error}</div>
            </div>
          </div>
        </div>
      )}
      {validation && validation.valid && validation.warnings.length > 0 && (
        <div className="rounded-xl border border-amber-300 bg-amber-50 p-3 text-xs text-amber-800 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-200">
          <div className="font-semibold">结构校验通过（含提示）</div>
          <ul className="mt-1 list-disc pl-4">
            {validation.warnings.map((w) => (
              <li key={w}>{w}</li>
            ))}
          </ul>
        </div>
      )}
      {saveMsg && (
        <div
          className={`flex items-start justify-between gap-3 rounded-xl border p-3 text-xs ${
            saveMsg.ok
              ? "border-emerald-300 bg-emerald-50 text-emerald-800 dark:border-emerald-800 dark:bg-emerald-950/40 dark:text-emerald-200"
              : "border-rose-300 bg-rose-50 text-rose-800 dark:border-rose-800 dark:bg-rose-950/40 dark:text-rose-200"
          }`}
        >
          <div className="flex items-start gap-2">
            <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
            <div>
              <div>{saveMsg.text}</div>
              {!saveMsg.ok && saveMsg.text.includes("server.token_env") && (
                <div className="mt-1">
                  原因：本机网关的访问令牌（<code>{draft.server.token_env}</code>）尚未配置。可点击右侧按钮自动生成一个随机令牌存入 Windows 凭据库并立即应用。
                </div>
              )}
            </div>
          </div>
          {!saveMsg.ok && saveMsg.text.includes("server.token_env") && (
            <button
              type="button"
              disabled={saving !== null}
              onClick={async () => {
                setSaving("apply");
                try {
                  await api.generateLocalToken(draft.server.token_env);
                  await onRefreshSecrets();
                  await handleApplyConfig();
                } catch (err) {
                  setSaveMsg({
                    ok: false,
                    text: err instanceof Error ? err.message : String(err),
                  });
                  setSaving(null);
                }
              }}
              className="shrink-0 rounded-lg border border-rose-300 bg-white px-2.5 py-1.5 text-[11px] font-semibold text-rose-700 hover:bg-rose-100 dark:border-rose-700 dark:bg-slate-900 dark:text-rose-200"
            >
              自动生成本机令牌并应用
            </button>
          )}
        </div>
      )}

      {/* Providers Section (Collapsible Accordion List) */}
      <ProviderListSection
        providers={draft.providers}
        providerUids={providerUids}
        expandedUids={expandedUids}
        allExpanded={allExpanded}
        secretMap={secretMap}
        secretError={secretError}
        pendingKeys={pendingKeys}
        revealedKeys={revealedKeys}
        secretBusyUid={secretBusyUid}
        onToggleExpandAll={toggleExpandAllProviders}
        onAddProvider={addProvider}
        onToggleExpand={toggleExpandProvider}
        onRemoveProvider={removeProvider}
        onUpdateProvider={updateProvider}
        onChangePendingKey={(uid, value) =>
          setPendingKeys((prev) => ({ ...prev, [uid]: value }))
        }
        onToggleRevealKey={(uid) =>
          setRevealedKeys((prev) => ({ ...prev, [uid]: !prev[uid] }))
        }
        onSaveInlineSecret={handleSaveInlineSecret}
        onDeleteSecret={handleDeleteSecret}
      />

      {/* Models Section: Upstream Discovery + Collapsible Visible Models */}
      <section className="space-y-3 rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="text-sm font-semibold">
              可用模型池（共 {draft.models.length} 个）
            </h2>
            <span className="text-[11px] text-slate-500 dark:text-slate-400">
              可从供应商 API 拉取或手动添加；加入模型池不会自动参与路由，请在下方基础智能路由或自定义智能路由中按需选用。
            </span>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {draft.providers.length > 0 && (
              <div className="flex items-center gap-1.5">
                <select
                  value={
                    draft.providers.some((p) => p.name === fetchTargetProvider)
                      ? fetchTargetProvider
                      : (draft.providers[0]?.name ?? "")
                  }
                  onChange={(e) => setFetchTargetProvider(e.target.value)}
                  className="rounded-lg border border-slate-200 bg-white px-2.5 py-1 text-xs dark:border-slate-700 dark:bg-slate-800"
                >
                  {draft.providers.map((p) => (
                    <option key={p.name} value={p.name}>
                      {p.name}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  disabled={fetchingModels || draft.providers.length === 0}
                  onClick={() => handleFetchProviderModels()}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-blue-200 bg-blue-50 px-2.5 py-1 text-xs font-medium text-blue-700 hover:bg-blue-100 disabled:opacity-60 dark:border-blue-800 dark:bg-blue-950/50 dark:text-blue-300"
                >
                  {fetchingModels ? (
                    <RefreshCw className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <CloudDownload className="h-3.5 w-3.5" />
                  )}
                  {fetchingModels ? "获取中..." : "从 API 获取模型列表"}
                </button>
              </div>
            )}

            <button
              type="button"
              onClick={() => void testAllModels()}
              disabled={batchTesting || !visibleTestInputs.length}
              title="测试当前筛选的模型；使用草稿配置与待保存密钥，可能产生少量 API 费用"
              className="inline-flex items-center gap-1 rounded-lg border border-blue-200 px-2.5 py-1 text-xs font-medium text-blue-700 hover:bg-blue-50 disabled:opacity-50 dark:border-blue-800 dark:text-blue-300 dark:hover:bg-blue-950/40"
            >
              {batchTesting && <RefreshCw className="h-3.5 w-3.5 animate-spin" />}
              {batchTesting ? "批量测试中..." : "测试全部"}
              <span className="text-[11px]">（{visibleTestInputs.length}）</span>
            </button>
            <button
              type="button"
              onClick={addModel}
              className="inline-flex items-center gap-1 rounded-lg border border-slate-200 px-2.5 py-1 text-xs font-medium hover:bg-slate-50 dark:border-slate-700 dark:hover:bg-slate-800"
            >
              <Plus className="h-3.5 w-3.5" />
              添加模型
            </button>
          </div>
        </div>

        {fetchError && (
          <div className="rounded-lg border border-rose-300 bg-rose-50 px-3 py-2 text-xs text-rose-700 dark:border-rose-800 dark:bg-rose-950/40 dark:text-rose-200">
            拉取模型列表失败：{fetchError}
          </div>
        )}

        {/* Discovered Models Selector Drawer */}
        {pickerProvider && discoveredByProvider[pickerProvider] && (
          <UpstreamModelPicker
            providerName={pickerProvider}
            allDiscovered={discoveredByProvider[pickerProvider]}
            search={pickerSearch}
            visibility={pickerVisibility}
            isModelVisible={isModelVisibleInDraft}
            onSearchChange={setPickerSearch}
            onVisibilityChange={setPickerVisibility}
            onSelectAllFiltered={selectAllFilteredDiscovered}
            onSyncLimits={syncDiscoveredLimits}
            onClearProviderModels={clearProviderModels}
            onClose={() => setPickerProvider(null)}
            onToggleModel={toggleDiscoveredModel}
          />
        )}

        <ModelTable
          models={draft.models}
          providers={draft.providers}
          basicRouting={draft.routing.basic_routing ?? { flash: [], flagship: [] }}
          routeGroups={draft.route_groups ?? []}
          modelUids={modelUids}
          expandedModelUids={expandedModelUids}
          search={modelSearch}
          providerFilter={modelProviderFilter}
          modelTests={currentModelTests}
          batchTesting={batchTesting}
          onTest={(index) => { if (!batchRunning.current) void testModel(testInputs[index]); }}
          onSearchChange={setModelSearch}
          onProviderFilterChange={setModelProviderFilter}
          onToggleExpandAll={() => {
            const allModelsExpanded =
              modelUids.length > 0 &&
              modelUids.every((uid) => expandedModelUids[uid]);
            if (allModelsExpanded) {
              setExpandedModelUids({});
            } else {
              const next: Record<string, boolean> = {};
              for (const uid of modelUids) next[uid] = true;
              setExpandedModelUids(next);
            }
          }}
          onToggleExpand={toggleExpandModel}
          onRemove={removeModel}
          onUpdate={updateModel}
        />
      </section>

      <BasicRoutePanel
        models={draft.models}
        providers={draft.providers}
        value={draft.routing.basic_routing ?? { flash: [], flagship: [] }}
        onChange={(basic_routing) => setDraft({
          ...draft,
          routing: { ...draft.routing, basic_routing },
        })}
      />
    </div>
  );
}
