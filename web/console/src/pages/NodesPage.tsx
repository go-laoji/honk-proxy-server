import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  Globe2,
  RefreshCw,
  Upload,
  Filter,
  ArrowLeft,
  Plus,
  ChevronDown,
} from "lucide-react";
import { Badge, Details } from "../components/ui";
import { SourceStats } from "../components/NodeSummary";
import NodeTable, {
  NodeActions,
  type NodeAction,
} from "../components/NodeTable";
import { ApiRequestError, getJson, postJson } from "../platform";
import HealthHistoryPanel from "../components/HealthHistoryPanel";
import ManualNodePanel from "../components/ManualNodePanel";
import {
  nodeAddress,
  nodeLocationLabel,
  nodeLocationSource,
  nodeReasons,
  nodeStates,
  type NodesOverview,
  type NodeView,
  type ImportRequest,
  type ImportPreview,
  type Ip2RegionUpdate,
} from "../nodes";

const message = (cause: unknown) =>
  cause instanceof Error ? cause.message : String(cause);
const date = (value: number | null) =>
  value === null ? "未提供" : new Date(value * 1000).toLocaleString("zh-CN");
const defaultSort = "expiry_desc";
const refreshIntervalMs = 5000;

function inventoryParams(query: string) {
  const params = new URLSearchParams(query);
  params.delete("hide_expired");
  params.delete("hide_deleted");
  if (!params.has("id")) {
    if (!params.has("sort")) params.set("sort", defaultSort);
    const state = params.get("state");
    if (state !== "expired" && state !== "deleted") {
      params.set("hide_expired", "true");
    }
    if (state !== "deleted") params.set("hide_deleted", "true");
  }
  return params;
}

function filterOptions(options: string[] = [], selected: string) {
  return selected && !options.includes(selected)
    ? [...options, selected]
    : options;
}

async function loadInventory(
  params: URLSearchParams,
  signal: AbortSignal,
): Promise<{ data: NodesOverview; legacy: boolean }> {
  try {
    return {
      data: await getJson<NodesOverview>(`api/v1/nodes?${params}`, signal),
      legacy: false,
    };
  } catch (cause) {
    if (
      (!params.has("hide_expired") && !params.has("hide_deleted")) ||
      !(cause instanceof ApiRequestError) ||
      !(
        (cause.status === 400 &&
          (!cause.code || cause.code === "invalid_server_response")) ||
        cause.message === "unsupported API path"
      )
    ) {
      throw cause;
    }
    if (params.has("hide_deleted")) {
      params.delete("hide_deleted");
      const result = await loadInventory(params, signal);
      result.data.nodes = result.data.nodes.filter(
        (node) => node.operation.state !== "deleted",
      );
      return result;
    }
    params.delete("hide_expired");
    return {
      data: await getJson<NodesOverview>(`api/v1/nodes?${params}`, signal),
      legacy: true,
    };
  }
}
const filters = [
  "search",
  "provider",
  "group",
  "protocol",
  "capability",
  "state",
  "remaining_max_secs",
  "sort",
  "limit",
];

export default function NodesPage() {
  const [query, setQuery] = useState(window.location.search);
  const [reload, setReload] = useState(0);
  const [value, setValue] = useState<NodesOverview | null>(null);
  const [legacy, setLegacy] = useState(false);
  const [error, setError] = useState("");
  const [loadError, setLoadError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [updatingRegion, setUpdatingRegion] = useState(false);
  const [regionNotice, setRegionNotice] = useState("");
  const [regionError, setRegionError] = useState("");
  const [deletion, setDeletion] = useState<{
    node: NodeView;
    kind: "delete" | "remove";
    revision: number;
  } | null>(null);
  const deleteDialog = useRef<HTMLDialogElement>(null);
  const [loading, setLoading] = useState(true);
  const [editing, setEditing] = useState(false);
  const [adding, setAdding] = useState(false);
  const [document, setDocument] = useState("");
  const [format, setFormat] = useState("lines");
  const [protocol, setProtocol] = useState("http");
  const [selectedRows, setSelectedRows] = useState("");
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [reviewed, setReviewed] = useState<ImportRequest | null>(null);
  const generation = useRef(0);
  const params = new URLSearchParams(query);
  const pageSizes = Array.from(
    new Set([20, 50, 100, 200, Number(params.get("limit") ?? 50)]),
  )
    .filter((n) => Number.isInteger(n) && n >= 1 && n <= 200)
    .sort((a, b) => a - b);
  const selectedId = params.get("id");
  const providerFilter = params.get("provider") ?? "";
  const groupFilter = params.get("group") ?? "";
  const refreshPaused =
    busy || editing || adding || !!deletion || updatingRegion;
  useEffect(() => {
    const pop = () => setQuery(window.location.search);
    window.addEventListener("popstate", pop);
    return () => window.removeEventListener("popstate", pop);
  }, []);
  useEffect(() => {
    const controller = new AbortController();
    const request = ++generation.current;
    setLoading(true);
    setLoadError("");
    void loadInventory(inventoryParams(query), controller.signal)
      .then((result) => {
        if (!controller.signal.aborted && generation.current === request) {
          setValue(result.data);
          setLegacy(result.legacy);
        }
      })
      .catch((cause: unknown) => {
        if (!controller.signal.aborted && generation.current === request) {
          setLoadError(message(cause));
          setValue(null);
        }
      })
      .finally(() => {
        if (!controller.signal.aborted && generation.current === request)
          setLoading(false);
      });
    return () => controller.abort();
  }, [query, reload]);
  useEffect(() => {
    if (selectedId || refreshPaused || loading) return;
    let timer: number | undefined;
    let pending: AbortController | null = null;
    const request = generation.current;

    function stop() {
      window.clearTimeout(timer);
      pending?.abort();
      pending = null;
    }
    function schedule() {
      if (!window.document.hidden) {
        timer = window.setTimeout(() => void refresh(), refreshIntervalMs);
      }
    }
    async function refresh() {
      if (window.document.hidden) return;
      const controller = new AbortController();
      pending = controller;
      try {
        const result = await loadInventory(
          inventoryParams(query),
          controller.signal,
        );
        if (!controller.signal.aborted && generation.current === request) {
          setValue(result.data);
          setLegacy(result.legacy);
          setLoadError("");
        }
      } catch (cause) {
        if (!controller.signal.aborted && generation.current === request) {
          setLoadError(`自动刷新失败，稍后重试。${message(cause)}`);
        }
      } finally {
        if (pending === controller) {
          pending = null;
          schedule();
        }
      }
    }
    function visibilityChanged() {
      stop();
      schedule();
    }
    schedule();
    window.document.addEventListener("visibilitychange", visibilityChanged);
    return () => {
      stop();
      window.document.removeEventListener(
        "visibilitychange",
        visibilityChanged,
      );
    };
  }, [query, reload, selectedId, loading, refreshPaused]);
  useEffect(() => {
    if (!document) return;
    const warn = (event: BeforeUnloadEvent) => {
      event.preventDefault();
    };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [document]);
  function navigate(next: URLSearchParams) {
    const search = next.toString();
    if (window.location.pathname.endsWith("/node-detail.html")) {
      window.location.assign(`./nodes.html${search ? `?${search}` : ""}`);
      return;
    }
    const url = `${window.location.pathname}${search ? `?${search}` : ""}`;
    window.history.pushState(null, "", url);
    setQuery(window.location.search);
  }
  function filter(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const next = new URLSearchParams();
    for (const key of filters) {
      const v = String(form.get(key) ?? "").trim();
      if (v) next.set(key, v);
    }
    navigate(next);
  }
  function page(offset: number) {
    const next = new URLSearchParams(query);
    next.set("offset", String(offset));
    navigate(next);
  }
  async function updateRegionDatabase() {
    setUpdatingRegion(true);
    setRegionNotice("");
    setRegionError("");
    try {
      const result = await postJson<Ip2RegionUpdate>(
        "api/v1/nodes/ip2region/update",
      );
      setValue((current) =>
        current ? { ...current, ip2region: result.database } : current,
      );
      setRegionNotice(result.updated ? "地区库已更新。" : "当前已是最新版本。");
      if (result.updated) setReload((n) => n + 1);
    } catch (cause) {
      setRegionError(
        cause instanceof ApiRequestError &&
          cause.code === "ip2region_update_busy"
          ? "地区库正在更新，请稍后再试。"
          : `检查地区库更新失败。${message(cause)}`,
      );
    } finally {
      setUpdatingRegion(false);
    }
  }
  function changed() {
    setPreview(null);
    setReviewed(null);
  }
  function requestAction(node: NodeView, kind: NodeAction) {
    if (!value || busy || loading) return;
    if (kind === "delete" || kind === "remove") {
      setDeletion({ node, kind, revision: value.running_revision });
      deleteDialog.current?.showModal();
    } else {
      void action(node, kind, value.running_revision);
    }
  }
  async function action(node: NodeView, kind: NodeAction, revision: number) {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const result = await postJson<{
        pool_refreshed: boolean;
        configuration_activation: { state: string } | null;
      }>("api/v1/nodes/action", {
        id: node.id,
        action: kind,
        expected_revision: revision,
        expected_control_version: node.operation.version,
        lease_id: node.lease_id,
        batch_id: node.batch_id,
        provider_id: node.provider_id,
      });
      if (result.configuration_activation?.state === "pending_restart") {
        setNotice(`${node.id}：删除已保存，服务重启后生效。`);
        return;
      }
      if (kind === "delete" || kind === "remove") {
        setNotice(`${node.id}：已删除`);
        if (!selectedId && value?.nodes.length === 1 && value.offset > 0) {
          page(Math.max(0, value.offset - Number(params.get("limit") ?? 50)));
        }
      } else {
        setNotice(
          `${node.id}：${kind === "enable" ? "已解除人工限制，当前准入状态见列表" : kind === "drain" ? "已停止新连接，现有连接自然排空" : "已禁用新连接"}`,
        );
      }
      if (!result.pool_refreshed)
        setError("节点操作已生效，当前池尚未完成重算；请刷新后重试此操作。");
    } catch (cause) {
      setError(
        cause instanceof ApiRequestError && cause.code === "node_referenced"
          ? `请先解除该节点的固定分组、指定路由或 DNS 出口引用，再删除。 ${cause.message}`
          : message(cause),
      );
    } finally {
      setBusy(false);
      setReload((n) => n + 1);
    }
  }
  async function importPreview() {
    if (!value) return;
    setBusy(true);
    setError("");
    setNotice("");
    setPreview(null);
    setReviewed(null);
    try {
      const selected = selectedRows.trim()
        ? selectedRows.split(",").map((s) => Number(s.trim()))
        : [];
      if (selected.some((n) => !Number.isInteger(n) || n < 1))
        throw new Error("选择行请填写逗号分隔的正整数");
      const input: ImportRequest = {
        document,
        format,
        default_protocol: protocol,
        expected_revision: value.running_revision,
        preview_checksum: null,
        selected_rows: selected,
      };
      const result = await postJson<ImportPreview>(
        "api/v1/nodes/import/preview",
        input,
      );
      setPreview(result);
      setReviewed({ ...input, preview_checksum: result.checksum });
    } catch (cause) {
      setError(message(cause));
    } finally {
      setBusy(false);
    }
  }
  async function applyImport() {
    if (!preview?.applicable || !reviewed) return;
    setBusy(true);
    setError("");
    try {
      await postJson("api/v1/nodes/import/apply", reviewed);
      setDocument("");
      setPreview(null);
      setReviewed(null);
      setEditing(false);
      setSelectedRows("");
      setNotice(
        `已导入并激活 ${preview.selected_count} 个静态节点；健康检查和业务准入独立判断。`,
      );
      setReload((n) => n + 1);
    } catch (cause) {
      setError(message(cause));
      setReload((n) => n + 1);
    } finally {
      setBusy(false);
    }
  }
  const selected = value?.nodes.find((n) => n.id === selectedId);
  return (
    <div className="space-y-3">
      <dialog
        ref={deleteDialog}
        className="panel panel-body fixed inset-0 m-auto w-[calc(100%-2rem)] max-w-md space-y-3 backdrop:bg-black/65"
        aria-labelledby="node-delete-title"
        aria-describedby="node-delete-description"
        onClose={() => setDeletion(null)}
      >
        <h2 id="node-delete-title">删除代理节点</h2>
        <p id="node-delete-description" className="muted break-words text-sm">
          {deletion?.kind === "remove"
            ? `节点 ${deletion.node.id} 将从当前配置中移除，已有连接会自然结束。`
            : `节点 ${deletion?.node.id ?? ""} 将从节点列表移除并停止接收新连接，已有连接会自然结束。`}
        </p>
        <div className="flex flex-wrap justify-end gap-2">
          <button
            type="button"
            autoFocus
            className="btn"
            onClick={() => deleteDialog.current?.close()}
          >
            取消
          </button>
          <button
            type="button"
            className="btn border-console-danger-border bg-console-danger-soft text-console-danger"
            onClick={() => {
              if (!deletion) return;
              deleteDialog.current?.close();
              void action(deletion.node, deletion.kind, deletion.revision);
            }}
          >
            确认删除
          </button>
        </div>
      </dialog>
      {!selectedId && (
        <section className="panel panel-body space-y-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
              <h2 className="flex items-center gap-2 text-sm font-semibold">
                <Globe2 size={16} aria-hidden="true" />
                节点库存
              </h2>
              <span className="muted text-xs">
                {refreshPaused ? "自动刷新暂缓" : "每 5 秒自动刷新"}
              </span>
            </div>
            <div className="flex flex-wrap gap-2">
              <button
                className="btn-primary"
                disabled={busy || loading || !value}
                onClick={() => {
                  setAdding(!adding);
                  setEditing(false);
                }}
                aria-expanded={adding}
              >
                <Plus size={15} />
                手动添加
              </button>
              <button
                className="btn"
                disabled={busy || loading}
                onClick={() => setReload((n) => n + 1)}
              >
                <RefreshCw size={15} />
                刷新节点
              </button>
              <button
                className="btn"
                disabled={busy}
                onClick={() => {
                  setEditing(!editing);
                  setAdding(false);
                }}
                aria-expanded={editing}
              >
                <Upload size={15} />
                批量导入
              </button>
              <a href="./providers.html" className="btn">
                供应商 / 订阅
              </a>
            </div>
          </div>
          {value?.ip2region && (
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs">
              <span className="muted">
                IP 地区库{" "}
                {value.ip2region.version ? (
                  <code>{value.ip2region.version}</code>
                ) : (
                  "未安装"
                )}
              </span>
              <button
                type="button"
                className="btn min-h-7 px-2 py-0.5 text-xs"
                disabled={updatingRegion}
                onClick={() => void updateRegionDatabase()}
              >
                {updatingRegion ? "正在检查更新…" : "检查地区库更新"}
              </button>
              {regionNotice && <span role="status">{regionNotice}</span>}
              {regionError && (
                <span role="alert" className="text-console-danger">
                  {regionError}
                </span>
              )}
            </div>
          )}
          {value && (
            <dl
              aria-label="节点库存摘要"
              className="muted flex flex-wrap gap-x-4 gap-y-1 text-xs tabular-nums"
            >
              {[
                ["库存", value.summary.inventory],
                ["当前池", value.summary.published],
                ["可准入", value.summary.eligible],
                ["近到期", value.summary.near_expiry],
                ["已到期", value.summary.expired],
                ["人工限制", value.summary.restricted],
              ].map(([label, count]) => (
                <div key={label} className="flex gap-1.5">
                  <dt>{label}</dt>
                  <dd className="font-semibold text-current">{count}</dd>
                </div>
              ))}
            </dl>
          )}
          {value && (
            <div
              className="flex flex-wrap items-center gap-1.5"
              role="group"
              aria-label="快捷状态筛选"
            >
              {(
                [
                  ["", `全部 (${value.summary.published})`],
                  ["eligible", `可用 (${value.summary.eligible})`],
                  ["unhealthy", "检测失败"],
                  ["disabled", `已禁用 (${value.summary.restricted})`],
                  ["near_expiry", `近到期 (${value.summary.near_expiry})`],
                ] as [string, string][]
              ).map(([stateVal, label]) => {
                const active = (params.get("state") ?? "") === stateVal;
                return (
                  <button
                    key={stateVal || "all"}
                    type="button"
                    aria-pressed={active}
                    className={
                      active
                        ? "btn-primary min-h-7 px-2.5 py-1 text-xs"
                        : "btn min-h-7 px-2.5 py-1 text-xs"
                    }
                    onClick={() => {
                      const next = new URLSearchParams(query);
                      next.delete("offset");
                      if (stateVal) next.set("state", stateVal);
                      else next.delete("state");
                      navigate(next);
                    }}
                  >
                    {label}
                  </button>
                );
              })}
            </div>
          )}
          <form
            key={query}
            onSubmit={filter}
            className="space-y-2"
            aria-label="节点筛选"
          >
            <div className="grid grid-cols-2 items-end gap-2 xl:grid-cols-[minmax(10rem,1.5fr)_minmax(8rem,1fr)_minmax(8rem,1fr)_auto]">
              <label className="form-field col-span-2 sm:col-span-1">
                名称、端点或地区
                <input
                  className="field"
                  name="search"
                  defaultValue={params.get("search") ?? ""}
                />
              </label>
              <label className="form-field">
                来源
                <select
                  className="field"
                  name="provider"
                  defaultValue={providerFilter}
                >
                  <option value="">全部来源</option>
                  <option value="@static">静态节点</option>
                  {filterOptions(
                    value?.providers,
                    providerFilter === "@static" ? "" : providerFilter,
                  ).map((id) => (
                    <option key={id}>{id}</option>
                  ))}
                </select>
              </label>
              <label className="form-field">
                状态
                <select
                  className="field"
                  name="state"
                  defaultValue={params.get("state") ?? ""}
                >
                  <option value="">未到期节点</option>
                  {Object.entries({
                    eligible: "可准入",
                    blocked: "不可准入",
                    near_expiry: "60 秒内到期",
                    expired: "已到期",
                    disabled: "已禁用",
                    draining: "排空中",
                    deleted: "已删除",
                    retired: "已退休 / 来源不可用",
                    healthy: "健康通过",
                    unhealthy: "检测失败",
                    unknown: "健康未知",
                  }).map(([v, label]) => (
                    <option value={v} key={v}>
                      {label}
                    </option>
                  ))}
                </select>
              </label>
              <div className="col-span-2 flex flex-wrap items-end gap-2 sm:col-span-1">
                <button className="btn" disabled={busy}>
                  <Filter size={15} />
                  应用筛选
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => navigate(new URLSearchParams())}
                >
                  重置
                </button>
              </div>
            </div>
            <details
              className="group"
              open={Boolean(
                params.get("group") ||
                params.get("protocol") ||
                params.get("capability") ||
                params.get("remaining_max_secs") ||
                (params.get("sort") ?? defaultSort) !== defaultSort ||
                (params.get("limit") ?? "50") !== "50",
              )}
            >
              <summary className="muted flex w-fit list-none items-center gap-1 rounded-sm text-xs">
                <ChevronDown
                  size={14}
                  className="-rotate-90 group-open:rotate-0"
                  aria-hidden="true"
                />
                高级筛选
              </summary>
              <div className="mt-2 grid gap-2 sm:grid-cols-3 xl:grid-cols-6">
                <label className="form-field">
                  分组
                  <select
                    className="field"
                    name="group"
                    defaultValue={groupFilter}
                  >
                    <option value="">全部分组</option>
                    {filterOptions(value?.groups, groupFilter).map((id) => (
                      <option key={id}>{id}</option>
                    ))}
                  </select>
                </label>
                <label className="form-field">
                  协议
                  <select
                    className="field"
                    name="protocol"
                    defaultValue={params.get("protocol") ?? ""}
                  >
                    <option value="">全部协议</option>
                    {["http", "https", "socks5"].map((p) => (
                      <option key={p}>{p}</option>
                    ))}
                  </select>
                </label>
                <label className="form-field">
                  能力
                  <select
                    className="field"
                    name="capability"
                    defaultValue={params.get("capability") ?? ""}
                  >
                    <option value="">全部能力</option>
                    <option value="tcp">TCP</option>
                    <option value="udp">UDP</option>
                    <option value="ipv4">IPv4 健康已证实</option>
                    <option value="ipv6">IPv6 健康已证实</option>
                  </select>
                </label>
                <label className="form-field">
                  剩余寿命不超过（秒）
                  <input
                    className="field"
                    name="remaining_max_secs"
                    type="number"
                    min="0"
                    defaultValue={params.get("remaining_max_secs") ?? ""}
                  />
                </label>
                <label className="form-field">
                  排序
                  <select
                    className="field"
                    name="sort"
                    defaultValue={params.get("sort") ?? defaultSort}
                  >
                    <option value="id">节点 ID</option>
                    <option value="expiry_asc">最早到期</option>
                    <option value="expiry_desc">最晚到期</option>
                  </select>
                </label>
                <label className="form-field">
                  每页
                  <select
                    className="field"
                    name="limit"
                    defaultValue={params.get("limit") ?? "50"}
                  >
                    {pageSizes.map((n) => (
                      <option key={n}>{n}</option>
                    ))}
                  </select>
                </label>
              </div>
            </details>
          </form>
          {value?.inventory_truncated && (
            <p role="alert" className="mt-3 text-sm text-console-warning">
              库存查询达到 200000 条租约上限，当前摘要为受限样本。
            </p>
          )}
          {value && legacy && (
            <p className="text-xs text-console-warning">
              当前服务版本仍返回到期记录。更新服务后可按有效期筛选并分页。
            </p>
          )}
        </section>
      )}
      {(error || loadError) && (
        <p
          role="alert"
          className="panel panel-body break-words text-sm text-console-danger"
        >
          {error || loadError}
        </p>
      )}
      {notice && (
        <p
          role="status"
          className="panel panel-body break-words text-sm text-console-success"
        >
          {notice}
        </p>
      )}
      {adding && (
        <ManualNodePanel
          revision={loading ? null : (value?.running_revision ?? null)}
          busy={busy}
          onBusy={setBusy}
          onRefresh={() => setReload((n) => n + 1)}
          onClose={() => setAdding(false)}
          onAdded={(id) => {
            setAdding(false);
            setError("");
            setNotice(`已添加静态节点 ${id}，可在列表查看健康与准入状态。`);
            navigate(new URLSearchParams({ provider: "@static", search: id }));
            setReload((n) => n + 1);
          }}
        />
      )}
      {editing && (
        <section className="panel panel-body space-y-4" aria-label="节点导入">
          <h2 className="font-semibold">批量导入节点</h2>
          <p className="muted text-xs leading-6">
            每行一个 HTTP / HTTPS / SOCKS5 地址或 host:port；支持 URL
            中的上游凭据。JSON 使用静态 UpstreamConfig 数组。最多 1000 条、1
            MiB；预览不发起连接或购买。输入可能包含凭据，离开页面前请完成或清空。
          </p>
          <div className="grid gap-3 sm:grid-cols-3">
            <label className="form-field">
              导入格式
              <select
                className="field"
                value={format}
                onChange={(e) => {
                  setFormat(e.target.value);
                  changed();
                }}
              >
                <option value="lines">逐行地址</option>
                <option value="json">JSON 数组</option>
              </select>
            </label>
            <label className="form-field">
              无协议地址默认使用
              <select
                className="field"
                value={protocol}
                onChange={(e) => {
                  setProtocol(e.target.value);
                  changed();
                }}
              >
                {["http", "https", "socks5"].map((p) => (
                  <option key={p}>{p}</option>
                ))}
              </select>
            </label>
            <label className="form-field">
              仅应用行号（可选，逗号分隔）
              <input
                className="field"
                value={selectedRows}
                onChange={(e) => {
                  setSelectedRows(e.target.value);
                  changed();
                }}
              />
            </label>
          </div>
          <label className="form-field">
            节点导入内容
            <textarea
              className="field editor-field min-h-40"
              value={document}
              onChange={(e) => {
                setDocument(e.target.value);
                changed();
              }}
              spellCheck={false}
            />
          </label>
          <div className="flex flex-wrap gap-2">
            <button
              className="btn"
              disabled={busy || !document.trim() || !value}
              onClick={() => void importPreview()}
            >
              预览并校验
            </button>
            <button
              className="btn"
              disabled={busy}
              onClick={() => {
                setDocument("");
                changed();
              }}
            >
              清空内容
            </button>
          </div>
          {preview && (
            <div aria-label="导入预览" className="space-y-3">
              <p className="text-sm">
                有效 {preview.valid_count} · 无效 {preview.invalid_count} · 选择{" "}
                {preview.selected_count}。
                {preview.applicable
                  ? "所选行可提交；激活时仍校验引用、资源和版本。"
                  : "请修正无效行，或明确填写有效行号后重新预览。"}
              </p>
              <div className="max-h-80 overflow-auto rounded-lg border border-console-border">
                {preview.rows.map((row) => (
                  <div
                    key={row.row}
                    className="break-all border-b border-console-border p-3 text-xs"
                  >
                    第 {row.row} 行 ·{" "}
                    {row.valid
                      ? `${row.protocol}://${row.host}:${row.port} · ${row.id}`
                      : `不支持 / 无效：${row.error_code}`}{" "}
                    {row.has_credentials && "· 含上游凭据（已隐藏）"}
                  </div>
                ))}
              </div>
              <button
                className="btn"
                disabled={busy || !preview.applicable || !reviewed}
                onClick={() => void applyImport()}
              >
                确认导入并激活所选节点
              </button>
            </div>
          )}
        </section>
      )}
      {selectedId && (
        <section className="panel" aria-label="节点详情">
          <div className="panel-header panel-toolbar">
            <h2 className="break-all font-semibold">节点详情 · {selectedId}</h2>
            <div className="flex flex-wrap gap-2">
              <button
                className="btn"
                disabled={busy || loading}
                onClick={() => setReload((n) => n + 1)}
              >
                <RefreshCw size={15} />
                刷新节点
              </button>
              <a className="btn" href="./nodes.html">
                <ArrowLeft size={15} />
                返回列表
              </a>
            </div>
          </div>
          {selected ? (
            <>
              <Details
                rows={[
                  ["端点", <code>{nodeAddress(selected)}</code>],
                  [
                    "准入状态",
                    <Badge active={selected.eligible}>
                      {selected.eligible ? "可准入" : "不可准入"}
                    </Badge>,
                  ],
                  [
                    "健康",
                    nodeStates[selected.health_state] ?? selected.health_state,
                  ],
                  ["人工状态", nodeStates[selected.operation.state]],
                  [
                    "IP 归属地",
                    selected.location
                      ? [
                          nodeLocationLabel(selected.location),
                          selected.location.isp,
                          `${nodeLocationSource(selected.location)} ${selected.location.ip}`,
                        ]
                          .filter(Boolean)
                          .join(" · ")
                      : "未知",
                  ],
                  ...(selected.region
                    ? [["供应商地区", selected.region] as [string, string]]
                    : []),
                  ...(selected.admission_reasons.length > 0
                    ? [
                        [
                          "限制原因",
                          selected.admission_reasons
                            .map((reason) => nodeReasons[reason] ?? reason)
                            .join(" · "),
                        ] as [string, string],
                      ]
                    : []),
                  [
                    "来源",
                    selected.provider_id ? (
                      <a
                        className="text-console-accent-ink"
                        href={
                          selected.kind === "subscription"
                            ? "./providers.html"
                            : `./provider-detail.html?id=${encodeURIComponent(selected.provider_id)}`
                        }
                      >
                        {selected.provider_id}
                      </a>
                    ) : (
                      "静态配置"
                    ),
                  ],
                  [
                    "租约 / 批次",
                    selected.lease_id === null
                      ? "无供应商租约"
                      : `#${selected.lease_id} / #${selected.batch_id}`,
                  ],
                  [
                    "接收 / 到期",
                    `${date(selected.received_at)} / ${date(selected.expires_at_unix)}`,
                  ],
                  [
                    "有效期依据",
                    selected.expiry_basis ??
                      (selected.kind === "subscription"
                        ? "标准订阅未声明供应商有效期；快照接收时间不是到期依据"
                        : "静态配置；未设置到期时间时不推断租约"),
                  ],
                  [
                    "上游凭据",
                    selected.has_credentials ? "已配置（隐藏）" : "未配置",
                  ],
                  [
                    "分组",
                    selected.groups.length
                      ? selected.groups.map((id) => (
                          <a
                            className="mr-2 text-console-accent-ink"
                            key={id}
                            href={`./group-detail.html?id=${encodeURIComponent(id)}`}
                          >
                            {id}
                          </a>
                        ))
                      : "没有匹配分组",
                  ],
                  ["标签", selected.tags.join("、") || "无"],
                  [
                    "业务拨号与连接",
                    <a
                      className="text-console-accent-ink"
                      href={`./connections.html?node=${encodeURIComponent(selected.id)}`}
                    >
                      {selected.active_connections}，查看业务交换 / 隧道 →
                    </a>,
                  ],
                  [
                    "能力",
                    `TCP ${selected.tcp_supported ? "支持" : "不支持"} / UDP ${selected.udp_supported ? "支持" : "不支持"}；IPv4/IPv6 以实际健康证据为准`,
                  ],
                ]}
              />
              <div className="space-y-2 border-t border-console-border p-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <NodeActions
                    node={selected}
                    disabled={busy || loading}
                    onAction={requestAction}
                  />
                  <a
                    href={`./health.html?node=${encodeURIComponent(selected.id)}`}
                    className="text-sm text-console-accent-ink"
                  >
                    健康检测与任务 →
                  </a>
                </div>
                {selected.health_results.length ? (
                  selected.health_results.map((r) => (
                    <p
                      key={r.profile_fingerprint}
                      className="break-words text-xs"
                    >
                      {r.transport.toUpperCase()} / {r.family} · {r.verdict} ·{" "}
                      {r.phase} · {date(r.checked_at)}
                      {r.error_code ? ` · ${r.error_code}` : ""}
                    </p>
                  ))
                ) : (
                  <p className="muted text-xs">
                    当前没有此节点的检测证据；不会把租约到期当作检测失败。
                  </p>
                )}
              </div>
            </>
          ) : (
            !loading && (
              <p className="muted p-5 text-sm">
                当前筛选下没有该节点，可返回列表或重置筛选。
              </p>
            )
          )}
        </section>
      )}
      {selectedId && <HealthHistoryPanel key={selectedId} node={selectedId} />}
      {!selectedId && (
        <section
          className="panel overflow-hidden"
          aria-label="节点查询结果"
          aria-busy={loading}
        >
          {value && value.nodes.length > 0 ? (
            <NodeTable
              nodes={value.nodes}
              disabled={busy || loading}
              onAction={requestAction}
            />
          ) : (
            <p className="muted p-5 text-center text-sm">
              {loading
                ? "正在读取实际节点库存…"
                : loadError
                  ? "节点列表暂不可用。"
                  : "没有符合筛选的节点；可手动添加、批量导入或调整筛选。"}
            </p>
          )}
          {value && (
            <div className="flex flex-wrap items-center justify-between gap-2 border-t border-console-border px-3 py-2">
              <p className="muted text-xs tabular-nums">
                {value.nodes.length > 0 &&
                  `第 ${value.offset + 1}–${value.offset + value.nodes.length} 个 · `}
                共 {value.filtered_total} 个 · r{value.running_revision} ·{" "}
                {date(value.evaluated_at_unix)}
              </p>
              <div className="flex gap-2">
                <button
                  className="btn"
                  disabled={loading || busy || value.offset === 0}
                  onClick={() =>
                    page(
                      Math.max(
                        0,
                        value.offset - Number(params.get("limit") ?? 50),
                      ),
                    )
                  }
                >
                  上一页
                </button>
                <button
                  className="btn"
                  disabled={loading || busy || value.next_offset === null}
                  onClick={() =>
                    value.next_offset !== null && page(value.next_offset)
                  }
                >
                  下一页
                </button>
              </div>
            </div>
          )}
        </section>
      )}
      {!selectedId && value && value.sources.length > 0 && (
        <details className="panel panel-body group">
          <summary className="flex w-fit list-none items-center gap-1 rounded-sm text-sm font-medium">
            <ChevronDown
              size={15}
              className="-rotate-90 group-open:rotate-0"
              aria-hidden="true"
            />
            来源水位与异常
            <span className="muted ml-1 text-xs">
              {value.sources.length} 个来源
            </span>
          </summary>
          <div className="mt-3">
            <SourceStats sources={value.sources} />
          </div>
        </details>
      )}
    </div>
  );
}
