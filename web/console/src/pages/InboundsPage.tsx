import { useState, type FormEvent } from "react";
import {
  Activity,
  ArrowRight,
  Cable,
  CircleHelp,
  Gauge,
  Pencil,
  Play,
  Plus,
  ShieldAlert,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { Badge, Details, Stat } from "../components/ui";
import {
  CopyButton,
  inboundProxyUrls,
  isLoopbackListen,
} from "../components/CopyButton";
import { postJson } from "../platform";
import type { ServiceData } from "../use-service";
import type { InboundStatus } from "../types";

const rate = (value: number) =>
  value ? `${value.toLocaleString()} B/s` : "不限";
const date = (value: number) => new Date(value * 1000).toLocaleString("zh-CN");

type InboundProtocol = InboundStatus["protocol"];
type ScopeMode = "loopback" | "lan" | "custom";

interface InboundFormState {
  editing: boolean;
  id: string;
  protocol: InboundProtocol;
  scope: ScopeMode;
  port: string;
  customListen: string;
  enabled: boolean;
  authEnabled: boolean;
  hadAuth: boolean;
  username: string;
  password: string;
  maxConnections: string;
  bytesPerSecond: string;
  tlsCertificate: string;
  tlsPrivateKey: string;
}

function defaultForm(): InboundFormState {
  return {
    editing: false,
    id: "unified-mixed",
    protocol: "mixed",
    scope: "loopback",
    port: "17904",
    customListen: "127.0.0.1:17904",
    enabled: true,
    authEnabled: false,
    hadAuth: false,
    username: "",
    password: "",
    maxConnections: "256",
    bytesPerSecond: "0",
    tlsCertificate: "",
    tlsPrivateKey: "",
  };
}

function formFromInbound(entry: InboundStatus): InboundFormState {
  const listen = entry.configured_listen;
  let scope: ScopeMode = "custom";
  let port = "17904";
  if (listen.startsWith("127.0.0.1:")) {
    scope = "loopback";
    port = listen.slice("127.0.0.1:".length);
  } else if (listen.startsWith("0.0.0.0:")) {
    scope = "lan";
    port = listen.slice("0.0.0.0:".length);
  }
  return {
    editing: true,
    id: entry.id,
    protocol: entry.protocol,
    scope,
    port,
    customListen: listen,
    enabled: entry.configured_enabled,
    authEnabled: Boolean(entry.auth_enabled),
    hadAuth: Boolean(entry.auth_enabled),
    username: "",
    password: "",
    maxConnections: String(entry.max_connections),
    bytesPerSecond: String(entry.bytes_per_second),
    tlsCertificate: "",
    tlsPrivateKey: "",
  };
}

export default function InboundsPage({
  data,
  refresh,
}: {
  data: ServiceData;
  refresh: () => Promise<void>;
}) {
  const [pending, setPending] = useState("");
  const [error, setError] = useState("");
  const [message, setMessage] = useState("");
  const [form, setForm] = useState<InboundFormState | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const { proxy } = data;
  const running = proxy.inbounds.filter((entry) => entry.running).length;

  async function toggle(entry: InboundStatus) {
    setPending(entry.id);
    setError("");
    setMessage("");
    try {
      const result = await postJson<InboundStatus>(
        `api/v1/inbounds/${encodeURIComponent(entry.id)}/${entry.running ? "stop" : "start"}`,
      );
      setMessage(
        `${entry.id} 已${result.running ? "启动" : "停止"}，运行操作不写回启动配置。`,
      );
      await refresh();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setPending("");
    }
  }

  async function submitForm(event: FormEvent) {
    event.preventDefault();
    if (!form) return;
    setError("");
    setMessage("");

    const listen =
      form.scope === "loopback"
        ? `127.0.0.1:${form.port.trim()}`
        : form.scope === "lan"
          ? `0.0.0.0:${form.port.trim()}`
          : form.customListen.trim();

    if (!form.id.trim()) {
      setError("请填写入口标识（仅限字母、数字、下划线或连字符）");
      return;
    }
    if (form.protocol === "https") {
      if (!form.tlsCertificate.trim() || !form.tlsPrivateKey.trim()) {
        setError("HTTPS 代理入口需要填写 TLS 证书与私钥路径");
        return;
      }
    }

    let credentials: { username: string; password: string } | null = null;
    if (form.authEnabled) {
      if (form.hadAuth && !form.username.trim() && !form.password) {
        credentials = { username: "[REDACTED]", password: "[REDACTED]" };
      } else if (!form.username.trim() || !form.password) {
        setError("启用认证时请填写用户名与密码");
        return;
      } else {
        credentials = {
          username: form.username.trim(),
          password: form.password,
        };
      }
    }

    setPending("save-form");
    try {
      await postJson("api/v1/inbounds", {
        id: form.id.trim(),
        protocol: form.protocol,
        listen,
        enabled: form.enabled,
        max_connections: Number(form.maxConnections) || 256,
        bytes_per_second: Number(form.bytesPerSecond) || 0,
        ...(credentials ? { credentials } : {}),
        ...(form.protocol === "https"
          ? {
              tls: {
                certificate: form.tlsCertificate.trim(),
                private_key: form.tlsPrivateKey.trim(),
              },
            }
          : {}),
      });
      setMessage(
        `入口 ${form.id.trim()} 已${form.editing ? "更新" : "创建"}并激活生效。`,
      );
      setForm(null);
      await refresh();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setPending("");
    }
  }

  async function removeInbound(id: string) {
    setPending(`delete:${id}`);
    setError("");
    setMessage("");
    try {
      await postJson(`api/v1/inbounds/${encodeURIComponent(id)}/delete`);
      setMessage(`入口 ${id} 已删除并激活配置。`);
      setConfirmDelete(null);
      if (form?.editing && form.id === id) setForm(null);
      await refresh();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setPending("");
    }
  }

  return (
    <>
      <div className="metric-grid">
        <Stat
          title="运行入口"
          value={`${running} / ${proxy.inbounds.length}`}
          detail="以实际监听状态为准"
          icon={Cable}
        />
        <Stat
          title="活跃连接"
          value={String(proxy.active_connections)}
          detail={`全局上限 ${proxy.limits.max_connections}`}
          icon={Activity}
        />
        <Stat
          title="默认选择可用上游"
          value={String(proxy.eligible_upstreams)}
          detail="遵守组范围、健康策略与剩余寿命；直连另由规则决定"
          icon={Gauge}
        />
        <Stat
          title="全局字节速率"
          value={rate(proxy.limits.bytes_per_second)}
          detail="所有入口共享，业务流量双向合计"
          icon={Gauge}
        />
      </div>

      <div className="panel panel-body mt-3 flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 items-start gap-2.5 text-xs leading-6">
          <CircleHelp
            size={17}
            className="mt-0.5 shrink-0 text-console-accent-ink"
            aria-hidden="true"
          />
          <p className="muted">
            可直接新建或编辑入口并热生效；单个卡片上的启停仅作用于当前运行态，停止会断开该入口的现有连接。
          </p>
        </div>
        <button
          type="button"
          className="btn-primary shrink-0"
          disabled={Boolean(pending) || proxy.shutting_down}
          onClick={() => {
            setError("");
            setMessage("");
            setForm(defaultForm());
          }}
        >
          <Plus size={15} aria-hidden="true" />
          新建入口
        </button>
      </div>

      {form && (
        <section className="panel panel-body mt-3" aria-label="入口配置表单">
          <div className="flex items-center justify-between gap-2">
            <div>
              <h2 className="font-semibold">
                {form.editing ? `编辑入口 ${form.id}` : "新建代理入口"}
              </h2>
              <p className="muted mt-0.5 text-xs">
                保存后自动创建配置版本并热激活，无需手改 TOML。
              </p>
            </div>
            <button
              type="button"
              className="icon-button"
              aria-label="关闭入口表单"
              onClick={() => setForm(null)}
            >
              <X size={18} aria-hidden="true" />
            </button>
          </div>

          <form
            className="mt-4 space-y-4"
            onSubmit={(event) => void submitForm(event)}
          >
            <div className="grid gap-3 md:grid-cols-2">
              <label className="form-field">
                协议类型
                <select
                  className="field"
                  value={form.protocol}
                  onChange={(e) => {
                    const next = e.target.value as InboundProtocol;
                    setForm((prev) =>
                      prev
                        ? {
                            ...prev,
                            protocol: next,
                            id: prev.editing
                              ? prev.id
                              : next === "mixed"
                                ? "unified-mixed"
                                : `proxy-${next}`,
                            port: prev.editing
                              ? prev.port
                              : next === "mixed"
                                ? "17904"
                                : next === "socks5"
                                  ? "17903"
                                  : next === "https"
                                    ? "17902"
                                    : "17901",
                          }
                        : null,
                    );
                  }}
                >
                  <option value="mixed">
                    混合入口（HTTP + SOCKS5，推荐单端口）
                  </option>
                  <option value="http">HTTP / CONNECT</option>
                  <option value="socks5">SOCKS5（TCP / UDP）</option>
                  <option value="https">HTTPS 代理（需 TLS 证书）</option>
                </select>
              </label>

              <label className="form-field">
                入口标识（ID）
                <input
                  className="field"
                  type="text"
                  value={form.id}
                  disabled={form.editing}
                  placeholder="例如 unified-mixed"
                  onChange={(e) =>
                    setForm((prev) =>
                      prev ? { ...prev, id: e.target.value } : null,
                    )
                  }
                />
              </label>

              <label className="form-field">
                访问范围
                <select
                  className="field"
                  value={form.scope}
                  onChange={(e) =>
                    setForm((prev) =>
                      prev
                        ? { ...prev, scope: e.target.value as ScopeMode }
                        : null,
                    )
                  }
                >
                  <option value="loopback">仅本机访问（127.0.0.1）</option>
                  <option value="lan">局域网 / 全部网卡（0.0.0.0）</option>
                  <option value="custom">自定义监听地址</option>
                </select>
              </label>

              {form.scope === "custom" ? (
                <label className="form-field">
                  监听地址
                  <input
                    className="field"
                    type="text"
                    value={form.customListen}
                    placeholder="例如 [::1]:17904 或 192.168.1.10:17904"
                    onChange={(e) =>
                      setForm((prev) =>
                        prev ? { ...prev, customListen: e.target.value } : null,
                      )
                    }
                  />
                </label>
              ) : (
                <label className="form-field">
                  监听端口
                  <input
                    className="field"
                    type="number"
                    min={1}
                    max={65535}
                    value={form.port}
                    onChange={(e) =>
                      setForm((prev) =>
                        prev ? { ...prev, port: e.target.value } : null,
                      )
                    }
                  />
                </label>
              )}
            </div>

            {form.scope === "lan" && !form.authEnabled && (
              <div className="flex items-start gap-2 rounded-lg border border-console-warning-border bg-console-warning-soft px-3 py-2 text-xs text-console-warning">
                <ShieldAlert
                  size={15}
                  className="mt-0.5 shrink-0"
                  aria-hidden="true"
                />
                <span>
                  监听 <code>0.0.0.0</code>{" "}
                  会向局域网或外部暴露代理端口，强烈建议勾选下方“启用用户名密码认证”。
                </span>
              </div>
            )}

            <div className="space-y-3 rounded-xl border border-console-border p-3.5">
              <div className="flex flex-wrap items-center gap-5">
                <label className="flex items-center gap-2 text-sm font-medium">
                  <input
                    type="checkbox"
                    checked={form.authEnabled}
                    onChange={(e) =>
                      setForm((prev) =>
                        prev
                          ? { ...prev, authEnabled: e.target.checked }
                          : null,
                      )
                    }
                  />
                  启用客户端用户名密码认证（HTTP Basic / SOCKS5 RFC 1929）
                </label>
                <label className="flex items-center gap-2 text-sm">
                  <input
                    type="checkbox"
                    checked={form.enabled}
                    onChange={(e) =>
                      setForm((prev) =>
                        prev ? { ...prev, enabled: e.target.checked } : null,
                      )
                    }
                  />
                  启动时自动监听
                </label>
              </div>

              {form.authEnabled && (
                <div className="grid gap-3 md:grid-cols-2">
                  <label className="form-field">
                    用户名（不能包含冒号）
                    <input
                      className="field"
                      type="text"
                      value={form.username}
                      placeholder={
                        form.hadAuth ? "留空保持现有用户名" : "例如 proxy-user"
                      }
                      onChange={(e) =>
                        setForm((prev) =>
                          prev ? { ...prev, username: e.target.value } : null,
                        )
                      }
                    />
                  </label>
                  <label className="form-field">
                    密码
                    <input
                      className="field"
                      type="password"
                      value={form.password}
                      placeholder={
                        form.hadAuth ? "留空保持现有密码" : "输入访问密码"
                      }
                      onChange={(e) =>
                        setForm((prev) =>
                          prev ? { ...prev, password: e.target.value } : null,
                        )
                      }
                    />
                  </label>
                </div>
              )}
            </div>

            {form.protocol === "https" && (
              <div className="grid gap-3 md:grid-cols-2">
                <label className="form-field">
                  TLS 证书路径
                  <input
                    className="field"
                    type="text"
                    value={form.tlsCertificate}
                    placeholder="certs/proxy-chain.pem"
                    onChange={(e) =>
                      setForm((prev) =>
                        prev
                          ? { ...prev, tlsCertificate: e.target.value }
                          : null,
                      )
                    }
                  />
                </label>
                <label className="form-field">
                  TLS 私钥路径
                  <input
                    className="field"
                    type="text"
                    value={form.tlsPrivateKey}
                    placeholder="certs/proxy-key.pem"
                    onChange={(e) =>
                      setForm((prev) =>
                        prev
                          ? { ...prev, tlsPrivateKey: e.target.value }
                          : null,
                      )
                    }
                  />
                </label>
              </div>
            )}

            <details className="rounded-lg border border-console-border px-3.5 py-2 text-xs">
              <summary className="cursor-pointer font-medium">
                高级选项（连接数上限与限速）
              </summary>
              <div className="mt-3 grid gap-3 md:grid-cols-2">
                <label className="form-field">
                  最大并发连接数
                  <input
                    className="field"
                    type="number"
                    min={1}
                    max={1000000}
                    value={form.maxConnections}
                    onChange={(e) =>
                      setForm((prev) =>
                        prev
                          ? { ...prev, maxConnections: e.target.value }
                          : null,
                      )
                    }
                  />
                </label>
                <label className="form-field">
                  入口速率限制（B/s，0 表示不限）
                  <input
                    className="field"
                    type="number"
                    min={0}
                    value={form.bytesPerSecond}
                    onChange={(e) =>
                      setForm((prev) =>
                        prev
                          ? { ...prev, bytesPerSecond: e.target.value }
                          : null,
                      )
                    }
                  />
                </label>
              </div>
            </details>

            <div className="flex flex-wrap items-center gap-2">
              <button
                type="submit"
                className="btn-primary"
                disabled={Boolean(pending)}
              >
                {pending === "save-form" ? "保存并生效中…" : "保存并生效"}
              </button>
              <button
                type="button"
                className="btn"
                disabled={Boolean(pending)}
                onClick={() => setForm(null)}
              >
                取消
              </button>
            </div>
          </form>
        </section>
      )}

      {!proxy.eligible_upstreams && (
        <p className="mt-3 rounded-xl border border-console-warning-border bg-console-warning-soft p-4 text-sm leading-7 text-console-warning">
          默认选择当前没有合格的代理池节点。规则可以明确直连或选择其他组，其余目标按规则处理；直连需要明确配置。
        </p>
      )}
      {error && (
        <p
          role="alert"
          className="mt-3 rounded-xl bg-console-danger-soft p-4 text-sm text-console-danger"
        >
          {error}。操作结果以刷新后的服务状态为准。
        </p>
      )}
      {message && (
        <p role="status" className="mt-3 text-sm text-console-success">
          {message}
        </p>
      )}

      <div className="mt-3 grid gap-3 xl:grid-cols-2">
        {proxy.inbounds.map((entry) => (
          <section
            key={entry.id}
            className="panel min-w-0"
            aria-label={`入口 ${entry.id}`}
          >
            <div className="panel-header panel-toolbar">
              <div className="min-w-0">
                <h2 className="truncate font-semibold">{entry.id}</h2>
                <p className="muted mt-1 text-xs">
                  {entry.protocol === "mixed"
                    ? "MIXED (HTTP + SOCKS5)"
                    : entry.protocol.toUpperCase()}{" "}
                  ·{" "}
                  {entry.auth_enabled ? "已启用用户名密码认证" : "无需代理账号"}
                </p>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <Badge active={entry.running}>
                  {entry.running ? "监听中" : "已停止"}
                </Badge>
                <button
                  className="btn"
                  disabled={Boolean(pending) || proxy.shutting_down}
                  aria-label={`${entry.running ? "停止" : "启动"} ${entry.id}`}
                  onClick={() => void toggle(entry)}
                >
                  {entry.running ? <Square size={14} /> : <Play size={14} />}
                  {pending === entry.id
                    ? "处理中…"
                    : entry.running
                      ? "停止"
                      : "启动"}
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={Boolean(pending) || proxy.shutting_down}
                  aria-label={`编辑 ${entry.id}`}
                  onClick={() => {
                    setError("");
                    setMessage("");
                    setConfirmDelete(null);
                    setForm(formFromInbound(entry));
                  }}
                >
                  <Pencil size={14} aria-hidden="true" />
                  编辑
                </button>
                <button
                  type="button"
                  className="btn text-console-danger"
                  disabled={Boolean(pending) || proxy.shutting_down}
                  aria-label={`删除 ${entry.id}`}
                  onClick={() =>
                    setConfirmDelete(
                      confirmDelete === entry.id ? null : entry.id,
                    )
                  }
                >
                  <Trash2 size={14} aria-hidden="true" />
                  删除
                </button>
              </div>
            </div>

            {confirmDelete === entry.id && (
              <div className="flex flex-wrap items-center justify-between gap-2 border-b border-console-border bg-console-danger-soft px-4 py-2.5 text-xs text-console-danger">
                <span>
                  确认删除入口 <strong>{entry.id}</strong>
                  ？删除后将立即停止监听并断开该入口的活跃连接。
                </span>
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    className="btn text-console-danger"
                    disabled={Boolean(pending)}
                    onClick={() => void removeInbound(entry.id)}
                  >
                    {pending === `delete:${entry.id}` ? "删除中…" : "确认删除"}
                  </button>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setConfirmDelete(null)}
                  >
                    取消
                  </button>
                </div>
              </div>
            )}

            <Details
              rows={[
                ["配置监听", <code>{entry.configured_listen}</code>],
                ["实际监听", <code>{entry.listen ?? "未监听"}</code>],
                ["启动时启用", entry.configured_enabled ? "是" : "否"],
                [
                  "客户端认证",
                  entry.auth_enabled ? "已启用（用户名 / 密码）" : "未启用",
                ],
                [
                  "手动运行覆盖",
                  entry.runtime_override == null
                    ? "未设置"
                    : entry.runtime_override
                      ? "启动"
                      : "停止",
                ],
                [
                  "连接使用",
                  `${entry.active_connections} / ${entry.max_connections}`,
                ],
                ["入口字节速率", rate(entry.bytes_per_second)],
                ["累计接入", String(entry.accepted_connections)],
                [
                  "拒绝 · 全局 / 入口上限",
                  `${entry.rejected_global_limit} / ${entry.rejected_inbound_limit}`,
                ],
                [
                  "失败 / 空闲回收",
                  `${entry.failed_connections} / ${entry.idle_timeouts}`,
                ],
                ...(entry.certificate
                  ? ([
                      [
                        "TLS 证书有效期",
                        entry.certificate.valid_now
                          ? "有效期内"
                          : "尚未生效或已过期",
                      ],
                      ["证书开始", date(entry.certificate.not_before_unix)],
                      ["证书到期", date(entry.certificate.not_after_unix)],
                    ] as [string, string][])
                  : []),
                ...(entry.last_error
                  ? ([["最近错误", entry.last_error]] as [string, string][])
                  : []),
              ]}
            />
            {entry.listen && (
              <div className="space-y-3 border-t border-console-border p-5">
                {!isLoopbackListen(entry.listen) && !entry.auth_enabled && (
                  <div className="flex items-start gap-2 rounded-lg border border-console-warning-border bg-console-warning-soft px-3 py-2 text-xs text-console-warning">
                    <ShieldAlert
                      size={15}
                      className="mt-0.5 shrink-0"
                      aria-hidden="true"
                    />
                    <span>
                      该入口监听在非回环地址且未开启认证，建议仅在受信任网络使用或点击“编辑”启用用户名密码认证。
                    </span>
                  </div>
                )}
                {inboundProxyUrls(entry).map((item) => (
                  <div key={item.url} className="space-y-1.5">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <p className="muted text-xs">{item.label}</p>
                      <div className="flex flex-wrap gap-1.5">
                        <CopyButton text={item.url} label="复制地址" />
                        <CopyButton text={item.curl} label="复制 curl" />
                      </div>
                    </div>
                    <pre className="code-block">
                      <code>{item.curl}</code>
                    </pre>
                  </div>
                ))}
              </div>
            )}
          </section>
        ))}
      </div>

      {!proxy.inbounds.length && !form && (
        <section className="panel panel-body mt-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 className="font-semibold">尚未配置代理入口</h2>
            <div className="flex flex-wrap gap-2">
              <button
                type="button"
                className="btn-primary"
                onClick={() => setForm(defaultForm())}
              >
                <Plus size={14} aria-hidden="true" />
                立即创建混合入口
              </button>
              <a href="./config.html" className="btn">
                打开配置管理 <ArrowRight size={14} aria-hidden="true" />
              </a>
            </div>
          </div>
          <p className="muted mt-3 text-sm leading-7">
            点击上方“立即创建混合入口”即可一键启用单端口 HTTP + SOCKS5
            统一入口，并按需开启用户名密码认证。
          </p>
        </section>
      )}

      <div className="mt-3 grid gap-3 xl:grid-cols-2">
        <section className="panel min-w-0">
          <h2 className="panel-header">有效资源限制</h2>
          <Details
            rows={[
              [
                "转发缓冲 · 每方向",
                `${proxy.limits.buffer_bytes.toLocaleString()} B`,
              ],
              [
                "HTTP 头缓冲上限",
                `${proxy.limits.max_header_bytes.toLocaleString()} B`,
              ],
              [
                "握手 / 上游连接超时",
                `${proxy.limits.handshake_timeout_ms} / ${proxy.limits.connect_timeout_ms} ms`,
              ],
              ["空闲超时", `${proxy.limits.idle_timeout_ms} ms`],
              [
                "最小剩余租约",
                `${proxy.limits.min_remaining_lifetime_secs} 秒`,
              ],
            ]}
          />
          <p className="muted p-5 text-xs leading-6">
            满额拒绝新连接并记录命中计数。0
            字节速率表示不限；限速等待不算空闲。停止会取消活动转发并回收额度。
          </p>
        </section>
        <section className="panel panel-body min-w-0">
          <h2 className="font-semibold">浏览器与系统接入</h2>
          <div className="muted mt-4 space-y-4 text-sm leading-7">
            <p>
              <strong>混合入口（Mixed）：</strong>
              同一端口自动识别 HTTP/CONNECT 与 SOCKS5（含 UDP
              ASSOCIATE），应用只需配置一个固定端口即可同时支持网页 HTTP 与
              SOCKS5 客户端。
            </p>
            <p>
              <strong>HTTP / CONNECT：</strong>
              在浏览器或系统填写代理主机和端口，HTTPS 目标使用同一 HTTP 入口，经
              CONNECT 保留端到端 TLS。
            </p>
            <p>
              <strong>HTTPS 代理：</strong>
              客户端到代理之间先建立 TLS，需客户端支持 https:// 代理、信任签发
              CA，访问名称必须匹配证书。curl 可使用 --proxy-cacert 提供代理 CA。
            </p>
            <p>
              <strong>SOCKS5 TCP / UDP：</strong>
              支持无认证或可选用户名密码认证（RFC 1929）；支持域名、IPv4、IPv6
              CONNECT 与 UDP ASSOCIATE。BIND 和 UDP 分片不支持。
            </p>
            <p>
              0.0.0.0 / [::] 是监听范围，接入时替换为可达的 Daemon
              主机地址；127.0.0.1 仅适用于 Daemon 本机。管理控制台与管理 API
              无需账号；代理入口可按需配置可选的 credentials（HTTP Basic /
              SOCKS5 RFC 1929），上游供应商凭据由服务端使用。
            </p>
          </div>
        </section>
      </div>
    </>
  );
}
