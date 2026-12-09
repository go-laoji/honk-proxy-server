import { useMemo, useState } from "react";
import {
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  CircleHelp,
  PlugZap,
  ShieldAlert,
} from "lucide-react";
import type { ServiceData } from "../use-service";
import { Badge, Details } from "../components/ui";
import {
  CopyButton,
  inboundProxyUrls,
  isLoopbackListen,
  isWildcardListen,
} from "../components/CopyButton";
import NodeSummary from "../components/NodeSummary";
import ConnectionSummary from "../components/ConnectionSummary";
import ObservationPanel from "../components/ObservationPanel";

export default function Overview({ data }: { data: ServiceData }) {
  const { status, capabilities, proxy } = data;
  const runningInbounds = useMemo(
    () =>
      proxy.inbounds
        .filter((entry) => entry.running && entry.listen)
        .sort((a, b) => {
          if (a.protocol === "mixed" && b.protocol !== "mixed") return -1;
          if (b.protocol === "mixed" && a.protocol !== "mixed") return 1;
          return a.id.localeCompare(b.id);
        }),
    [proxy.inbounds],
  );
  const [selectedId, setSelectedId] = useState<string>("");
  const activeInbound =
    runningInbounds.find((entry) => entry.id === selectedId) ??
    runningInbounds[0] ??
    null;
  const activeUrls = activeInbound ? inboundProxyUrls(activeInbound) : [];
  const primaryUrl = activeUrls[0]?.url ?? "";

  const seconds = status.uptime_seconds;
  const uptime =
    seconds < 60
      ? `${seconds} 秒`
      : seconds < 3600
        ? `${Math.floor(seconds / 60)} 分钟`
        : seconds < 86400
          ? `${Math.floor(seconds / 3600)} 小时 ${Math.floor((seconds % 3600) / 60)} 分钟`
          : `${Math.floor(seconds / 86400)} 天 ${Math.floor((seconds % 86400) / 3600)} 小时`;

  const unreadyReason = !runningInbounds.length
    ? {
        detail: "管理连接已建立，但当前没有运行中的代理入口。",
        cta: "前往启动入口",
        href: "./inbounds.html",
      }
    : proxy.eligible_upstreams === 0
      ? {
          detail: "代理入口已监听，但当前没有可用的出口节点。",
          cta: "添加代理节点",
          href: "./nodes.html",
        }
      : {
          detail: "管理连接已建立。请检查代理入口证书、规则与转发路径。",
          cta: "查看代理入口",
          href: "./inbounds.html",
        };

  const openNonLoopback =
    activeInbound?.listen &&
    !isLoopbackListen(activeInbound.listen) &&
    !activeInbound.auth_enabled;

  return (
    <div className="space-y-3">
      {/* 1. 顶部网关状态横幅：一屏明确当前能否使用及下一步 */}
      <section
        className={`panel panel-body flex flex-wrap items-center justify-between gap-3 border-l-4 ${
          status.proxy_ready
            ? "border-l-console-success"
            : "border-l-console-warning"
        }`}
        aria-label="代理网关状态"
      >
        <div className="flex min-w-0 items-start gap-3">
          {status.proxy_ready ? (
            <CheckCircle2
              size={20}
              className="mt-0.5 shrink-0 text-console-success"
              aria-hidden="true"
            />
          ) : (
            <CircleHelp
              size={20}
              className="mt-0.5 shrink-0 text-console-warning"
              aria-hidden="true"
            />
          )}
          <div className="min-w-0">
            <p className="text-sm font-semibold">
              {status.proxy_ready
                ? `代理已就绪 · ${runningInbounds.length} 个入口监听中 · ${proxy.eligible_upstreams} 个可用出口`
                : "代理服务尚未就绪"}
            </p>
            <p className="muted mt-0.5 text-xs leading-5">
              {status.proxy_ready
                ? "应用程序只需固定连接下方代理地址，上游节点切换与健康轮换由本服务自动处理。"
                : unreadyReason.detail}
            </p>
          </div>
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-2">
          {status.proxy_ready ? (
            <>
              <a href="./nodes.html" className="btn">
                管理出口节点
              </a>
              <a href="./inbounds.html" className="btn">
                代理入口 <ArrowRight size={14} aria-hidden="true" />
              </a>
            </>
          ) : (
            <>
              <a href={unreadyReason.href} className="btn-primary">
                {unreadyReason.cta} <ArrowRight size={14} aria-hidden="true" />
              </a>
              <a href="./providers.html" className="btn">
                配置上游供应商
              </a>
            </>
          )}
        </div>
      </section>

      {/* 2. 统一接入卡片（或首次 3 步引导） */}
      <section className="panel panel-body" aria-label="快速接入指南">
        {activeInbound && activeInbound.listen ? (
          <div className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <PlugZap
                  size={17}
                  className="text-console-accent-ink"
                  aria-hidden="true"
                />
                <h2 className="font-semibold">把应用连接到这里</h2>
              </div>
              {runningInbounds.length > 1 && (
                <div
                  className="flex flex-wrap gap-1.5"
                  role="tablist"
                  aria-label="选择运行中的代理入口"
                >
                  {runningInbounds.map((entry) => {
                    const selected = entry.id === activeInbound.id;
                    return (
                      <button
                        key={entry.id}
                        type="button"
                        role="tab"
                        aria-selected={selected}
                        className={selected ? "btn-primary" : "btn"}
                        onClick={() => setSelectedId(entry.id)}
                      >
                        {entry.id} ·{" "}
                        {entry.protocol === "mixed"
                          ? "MIXED"
                          : entry.protocol.toUpperCase()}
                      </button>
                    );
                  })}
                </div>
              )}
            </div>

            <div className="grid gap-2.5 lg:grid-cols-2">
              {activeUrls.map((item) => (
                <div
                  key={item.url}
                  className="flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-xl border border-console-border bg-console-soft px-3.5 py-2.5"
                >
                  <div className="min-w-0 flex-1">
                    <p className="muted text-[11px]">{item.label}</p>
                    <code className="mt-0.5 block break-all text-sm font-semibold">
                      {item.url}
                    </code>
                  </div>
                  <CopyButton text={item.url} label="复制地址" />
                </div>
              ))}
            </div>

            <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs">
              <span className="muted">
                入口：<strong>{activeInbound.id}</strong>（
                {activeInbound.protocol === "mixed"
                  ? "同端口支持 HTTP + SOCKS5"
                  : activeInbound.protocol.toUpperCase()}
                ）
              </span>
              <span className="muted">
                客户端认证：
                <strong>
                  {activeInbound.auth_enabled ? "已启用用户名密码" : "无认证"}
                </strong>
              </span>
              {isWildcardListen(activeInbound.listen) && (
                <span className="muted">
                  监听为 <code>{activeInbound.listen}</code>
                  ，其他设备连接时请将主机替换为本机局域网 IP
                </span>
              )}
            </div>

            {openNonLoopback && (
              <div className="flex items-start gap-2 rounded-lg border border-console-warning-border bg-console-warning-soft px-3 py-2 text-xs text-console-warning">
                <ShieldAlert
                  size={15}
                  className="mt-0.5 shrink-0"
                  aria-hidden="true"
                />
                <span>
                  该入口监听在非回环地址且未启用用户名密码认证，建议仅在受信任内网使用，或在配置中为该入口添加{" "}
                  <code>[proxy.inbounds.credentials]</code>。
                </span>
              </div>
            )}

            <details className="rounded-lg border border-console-border px-3.5 py-2 text-xs">
              <summary className="cursor-pointer font-medium">
                展开命令行与代码接入示例（curl / Python）
              </summary>
              <div className="mt-3 space-y-2.5">
                {activeUrls.map((item) => (
                  <div key={item.curl} className="space-y-1">
                    <div className="flex items-center justify-between gap-2">
                      <span className="muted">{item.label}（curl）</span>
                      <CopyButton text={item.curl} label="复制命令" />
                    </div>
                    <pre className="code-block">
                      <code>{item.curl}</code>
                    </pre>
                  </div>
                ))}
                {primaryUrl && (
                  <div className="space-y-1">
                    <div className="flex items-center justify-between gap-2">
                      <span className="muted">Python requests 示例</span>
                      <CopyButton
                        text={`proxies = {"http": "${primaryUrl}", "https": "${primaryUrl}"}`}
                        label="复制代码"
                      />
                    </div>
                    <pre className="code-block">
                      <code>{`proxies = {"http": "${primaryUrl}", "https": "${primaryUrl}"}`}</code>
                    </pre>
                  </div>
                )}
              </div>
            </details>
          </div>
        ) : (
          <div className="space-y-3">
            <div className="flex items-center gap-2">
              <AlertTriangle
                size={17}
                className="text-console-warning"
                aria-hidden="true"
              />
              <h2 className="font-semibold">三步开始使用统一代理网关</h2>
            </div>
            <div className="grid gap-2.5 md:grid-cols-3">
              <div className="rounded-xl border border-console-border p-3.5">
                <p className="text-xs font-semibold">1. 准备代理入口</p>
                <p className="muted mt-1 text-xs leading-5">
                  推荐使用 <code>mixed</code> 混合入口，一个端口同时兼容网页
                  HTTP 与 SOCKS5。
                </p>
                <a href="./inbounds.html" className="text-link mt-2.5">
                  打开代理入口 <ArrowRight size={13} aria-hidden="true" />
                </a>
              </div>
              <div className="rounded-xl border border-console-border p-3.5">
                <p className="text-xs font-semibold">2. 添加上游出口</p>
                <p className="muted mt-1 text-xs leading-5">
                  手动导入静态代理节点、配置订阅链接或接入短效供应商 API。
                </p>
                <a href="./nodes.html" className="text-link mt-2.5">
                  管理代理节点 <ArrowRight size={13} aria-hidden="true" />
                </a>
              </div>
              <div className="rounded-xl border border-console-border p-3.5">
                <p className="text-xs font-semibold">3. 应用固定连接</p>
                <p className="muted mt-1 text-xs leading-5">
                  入口就绪后，回到此处一键复制代理地址填入浏览器或程序。
                </p>
                <a href="./config.html" className="text-link mt-2.5">
                  打开配置管理 <ArrowRight size={13} aria-hidden="true" />
                </a>
              </div>
            </div>
          </div>
        )}
      </section>

      <ConnectionSummary
        key={`connections:${data.endpoint}`}
        endpoint={data.endpoint}
      />

      <div className="grid items-start gap-3 xl:grid-cols-[minmax(0,2fr)_minmax(16rem,1fr)]">
        <ObservationPanel key={data.endpoint} />
        <section className="panel panel-body" aria-labelledby="runtime-heading">
          <h2 id="runtime-heading" className="font-semibold">
            运行状态
          </h2>
          <dl className="dashboard-status mt-2">
            <div>
              <dt>管理服务</dt>
              <dd>
                <Badge active={status.management_ready}>
                  {status.management_ready ? "运行中" : "未就绪"}
                </Badge>
              </dd>
            </div>
            <div>
              <dt>代理数据面</dt>
              <dd>
                <Badge active={status.proxy_ready}>
                  {status.proxy_ready ? "已就绪" : "未就绪"}
                </Badge>
              </dd>
            </div>
            <div>
              <dt>Linux eBPF</dt>
              <dd>
                <Badge active={capabilities.linux_ebpf.ready}>
                  {capabilities.linux_ebpf.ready
                    ? "已接管"
                    : capabilities.linux_ebpf.platform_supported
                      ? "未启用"
                      : "当前平台不可用"}
                </Badge>
              </dd>
            </div>
            <div>
              <dt>持续运行</dt>
              <dd className="tabular-nums">{uptime}</dd>
            </div>
          </dl>
          <a href="./inbounds.html" className="text-link mt-4">
            查看代理入口 <ArrowRight size={14} aria-hidden="true" />
          </a>
        </section>
      </div>

      <NodeSummary key={`nodes:${data.endpoint}`} endpoint={data.endpoint} />

      <div className="grid gap-3 xl:grid-cols-5">
        <section className="panel xl:col-span-3">
          <div className="panel-header panel-toolbar">
            <h2 className="font-semibold">当前服务</h2>
            <Badge active={status.management_ready}>
              {status.management_ready ? "连接正常" : "未就绪"}
            </Badge>
          </div>
          <Details
            rows={[
              ["实例名称", status.instance_name],
              ["服务地址", data.endpoint],
              ["运行平台", status.platform],
              ["服务版本", status.version.version],
            ]}
          />
          <details className="border-t border-console-border px-4 py-2.5 text-xs">
            <summary className="muted cursor-pointer">
              查看实例标识与构建信息
            </summary>
            <div className="mt-2">
              <Details
                rows={[
                  [
                    "实例标识",
                    <code className="text-xs">{status.instance_id}</code>,
                  ],
                  ["API 版本", status.version.api_version],
                  [
                    "Web 构建",
                    <code className="text-xs">
                      {status.version.web_build_id?.slice(0, 16) ??
                        "未包含控制台资源"}
                    </code>,
                  ],
                ]}
              />
            </div>
          </details>
        </section>
        <section className="panel xl:col-span-2">
          <div className="panel-header">
            <h2 className="font-semibold">代理协议能力</h2>
            <p className="muted mt-1 text-xs">读取服务实际返回的可用状态</p>
          </div>
          <div className="space-y-3 p-4">
            {[
              ["HTTP / CONNECT", capabilities.http_proxy.available],
              ["HTTPS 代理", capabilities.https_proxy.available],
              ["SOCKS5 TCP", capabilities.socks5_proxy.available],
              [
                "混合入口 (HTTP + SOCKS5)",
                capabilities.mixed_proxy?.available ?? false,
              ],
              [
                "SOCKS5 UDP ASSOCIATE",
                capabilities.socks5_udp?.available ?? false,
              ],
            ].map(([label, enabled]) => (
              <div
                key={String(label)}
                className="flex items-center justify-between"
              >
                <span className="text-sm">{label}</span>
                <Badge active={Boolean(enabled)}>
                  {enabled ? "可用" : "不可用"}
                </Badge>
              </div>
            ))}
          </div>
        </section>
      </div>
    </div>
  );
}
