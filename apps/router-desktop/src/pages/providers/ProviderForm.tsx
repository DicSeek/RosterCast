import type {
  AuthMode,
  Protocol,
  ProviderConfig,
  SecretSource,
} from "../../lib/types";
import { SecretField } from "./SecretField";
import type { SecretFieldProps } from "./SecretField";

export interface ProviderFormProps {
  provider: ProviderConfig;
  onChange: (patch: Partial<ProviderConfig>) => void;
  secret: SecretFieldProps;
}

export function ProviderForm({
  provider,
  onChange,
  secret,
}: ProviderFormProps) {
  return (
    <div className="space-y-3 border-t border-slate-200 bg-white p-3.5 dark:border-slate-700 dark:bg-slate-900">
      <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-3">
        <label className="space-y-1">
          <span className="text-[11px] text-slate-500">
            供应商名称（唯一标识）
          </span>
          <input
            type="text"
            value={provider.name}
            onChange={(e) => onChange({ name: e.target.value })}
            className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono text-xs font-semibold dark:border-slate-700 dark:bg-slate-950"
          />
        </label>

        <label className="space-y-1">
          <span className="text-[11px] text-slate-500">协议类型</span>
          <select
            value={provider.protocol}
            onChange={(e) =>
              onChange({ protocol: e.target.value as Protocol })
            }
            className="w-full rounded-md border border-slate-200 bg-white px-2 py-1.5 dark:border-slate-700 dark:bg-slate-800"
          >
            <option value="responses">OpenAI Responses</option>
            <option value="messages">Anthropic Messages</option>
          </select>
        </label>

        <label className="space-y-1">
          <span className="text-[11px] text-slate-500">认证头模式</span>
          <select
            value={
              provider.auth_mode ??
              (provider.protocol === "responses" ? "bearer" : "x_api_key")
            }
            onChange={(e) =>
              onChange({ auth_mode: e.target.value as AuthMode })
            }
            className="w-full rounded-md border border-slate-200 bg-white px-2 py-1.5 dark:border-slate-700 dark:bg-slate-800"
          >
            <option value="bearer">Authorization: Bearer</option>
            <option value="x_api_key">x-api-key</option>
          </select>
        </label>
      </div>

      <div className="space-y-1.5 text-xs">
        <label className="block space-y-1">
          <span className="text-[11px] text-slate-500">
            Base URL（协议根路径，如 https://api.openai.com/v1）
          </span>
          <input
            type="text"
            value={provider.base_url}
            onChange={(e) => onChange({ base_url: e.target.value })}
            className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono text-xs dark:border-slate-700 dark:bg-slate-950"
          />
        </label>
        <label
          className={`flex items-center gap-2 rounded-md px-2 py-1 text-xs ${
            provider.base_url.trim().toLowerCase().startsWith("http://") &&
            !provider.allow_insecure_loopback
              ? "border border-amber-300 bg-amber-50 text-amber-800 dark:border-amber-700 dark:bg-amber-950/40 dark:text-amber-200"
              : "text-slate-600 dark:text-slate-300"
          }`}
        >
          <input
            type="checkbox"
            checked={provider.allow_insecure_loopback}
            onChange={(e) =>
              onChange({ allow_insecure_loopback: e.target.checked })
            }
          />
          <span>
            允许本机回环明文 http://（仅限 127.0.0.1 / localhost 本地服务或模拟上游）
            {provider.base_url.trim().toLowerCase().startsWith("http://") &&
              !provider.allow_insecure_loopback && (
                <strong className="ml-1.5 text-amber-700 dark:text-amber-300">
                  — 使用 http:// 地址必须勾选此项
                </strong>
              )}
          </span>
        </label>
      </div>

      <SecretField {...secret} />

      <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-2">
        <label className="space-y-1">
          <span className="text-[11px] text-slate-500">
            密钥引用名（仅索引标识，非密钥本身）
          </span>
          <input
            type="text"
            value={provider.api_key_env}
            onChange={(e) => onChange({ api_key_env: e.target.value })}
            className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono dark:border-slate-700 dark:bg-slate-950"
          />
        </label>

        <label className="space-y-1">
          <span className="text-[11px] text-slate-500">密钥读取来源</span>
          <select
            value={provider.secret_source}
            onChange={(e) =>
              onChange({ secret_source: e.target.value as SecretSource })
            }
            className="w-full rounded-md border border-slate-200 bg-white px-2 py-1.5 dark:border-slate-700 dark:bg-slate-800"
          >
            <option value="env_or_keyring">凭据库优先 / 环境变量</option>
            <option value="keyring">仅 Windows 凭据库</option>
            <option value="env">仅环境变量</option>
          </select>
        </label>
      </div>

      <label className="block space-y-1 text-xs">
        <span className="text-[11px] text-slate-500">
          自定义 User-Agent（可选，仅在供应商要求特定客户端标识时填写）
        </span>
        <input
          type="text"
          value={provider.user_agent ?? ""}
          placeholder="留空则使用网关默认 UA"
          onChange={(e) =>
            onChange({
              user_agent: e.target.value.trim() ? e.target.value : null,
            })
          }
          className="w-full rounded-md border border-slate-200 bg-slate-50 px-2.5 py-1.5 font-mono text-xs dark:border-slate-700 dark:bg-slate-950"
        />
        <span className="block text-[11px] text-slate-400">
          说明：部分中转站按客户端 UA 白名单放行（拒绝时返回 403 client_not_allowed）。网关默认不冒充客户端；只有在你知道上游要求哪一个标识时才在这里显式指定。
        </span>
      </label>
    </div>
  );
}
