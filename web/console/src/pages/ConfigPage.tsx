import { useEffect, useRef, useState } from "react";
import {
  FileCode2,
  GitBranch,
  Play,
  RotateCcw,
  Download,
  Upload,
  CheckCheck,
  Save,
  RefreshCw,
  Database,
} from "lucide-react";
import { Badge, Details, Stat } from "../components/ui";
import { getJson, postJson, saveConfiguration } from "../platform";
import type {
  ConfigRevision,
  ConfigValidation,
  ConfigWorkspace,
} from "../types";

const date = (time: number) => new Date(time * 1000).toLocaleString("zh-CN");
const preview = (value: unknown) =>
  JSON.stringify(value, null, 2)?.slice(0, 5000) ?? "null";
const message = (error: unknown) =>
  error instanceof Error
    ? error.message
    : typeof error === "string"
      ? error
      : JSON.stringify(error);

type EditorConfig = {
  toml: string;
  expected_revision: number;
  expected_draft_version: number;
  use_draft_credentials: boolean;
};

function editorFromWorkspace(
  state: ConfigWorkspace,
  preferDraft = true,
): EditorConfig {
  const useDraft =
    preferDraft && state.draft.base_revision === state.desired_revision;
  return {
    toml: useDraft ? state.draft.toml : state.desired_toml,
    expected_revision: state.desired_revision,
    expected_draft_version: state.draft.version,
    use_draft_credentials: useDraft,
  };
}

const staleDraftNotice = "共享草稿基于旧版本，已载入最新期望配置。";

export default function ConfigPage({
  refreshService,
}: {
  refreshService: () => Promise<void>;
}) {
  const [workspace, setWorkspace] = useState<ConfigWorkspace | null>(null);
  const [editor, setEditor] = useState<EditorConfig | null>(null);
  const [note, setNote] = useState("");
  const [validation, setValidation] = useState<ConfigValidation | null>(null);
  const [validated, setValidated] = useState<EditorConfig | null>(null);
  const [saved, setSaved] = useState<ConfigRevision | null>(null);
  const [pending, setPending] = useState("");
  const [error, setError] = useState("");
  const [info, setInfo] = useState("");
  const [linkedRevision, setLinkedRevision] = useState<{
    revision: number;
    toml: string;
  } | null>(null);
  const [linkedError, setLinkedError] = useState("");
  const link = new URLSearchParams(window.location.search);
  const revisionLink = link.get("revision");
  const epochLink = link.get("epoch");
  const mounted = useRef(true);
  const fileInput = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (!revisionLink) return;
    const controller = new AbortController();
    if (!/^[1-9]\d*$/.test(revisionLink)) {
      setLinkedError("关联配置版本 ID 无效");
      return;
    }
    void getJson<{ revision: number; toml: string }>(
      `api/v1/config/revisions/${revisionLink}${epochLink ? `?expected_epoch=${encodeURIComponent(epochLink)}` : ""}`,
      controller.signal,
    )
      .then((value) => {
        if (!controller.signal.aborted) setLinkedRevision(value);
      })
      .catch((cause) => {
        if (!controller.signal.aborted) setLinkedError(message(cause));
      });
    return () => controller.abort();
  }, [revisionLink, epochLink]);
  useEffect(() => {
    mounted.current = true;
    const controller = new AbortController();
    void getJson<ConfigWorkspace>("api/v1/config/workspace", controller.signal)
      .then((state) => {
        if (!controller.signal.aborted) {
          setWorkspace(state);
          const loaded = editorFromWorkspace(state);
          setEditor(loaded);
          if (!loaded.use_draft_credentials) setInfo(staleDraftNotice);
        }
      })
      .catch((cause) => {
        if (!controller.signal.aborted) setError(message(cause));
      });
    return () => {
      mounted.current = false;
      controller.abort();
    };
  }, []);
  async function reload() {
    const state = await getJson<ConfigWorkspace>("api/v1/config/workspace");
    if (mounted.current) {
      setWorkspace(state);
      setValidation(null);
      setValidated(null);
    }
    return state;
  }
  async function reloadEditor(preferDraft: boolean) {
    const state = await reload();
    if (!mounted.current) return;
    const loaded = editorFromWorkspace(state, preferDraft);
    setEditor(loaded);
    setSaved(null);
    setInfo(
      preferDraft
        ? loaded.use_draft_credentials
          ? "已重新载入共享草稿。"
          : staleDraftNotice
        : "已载入最新期望配置。",
    );
  }
  async function run(label: string, operation: () => Promise<void>) {
    setPending(label);
    setError("");
    setInfo("");
    try {
      await operation();
    } catch (cause) {
      if (mounted.current) setError(message(cause));
    } finally {
      if (mounted.current) setPending("");
    }
  }
  function body() {
    return {
      ...editor!,
      note: note || "控制台保存",
    };
  }
  async function validate() {
    const result = await postJson<ConfigValidation>(
      "api/v1/config/validate",
      body(),
    );
    if (mounted.current) {
      setValidation(result);
      setValidated(editor);
      setInfo(
        result.valid
          ? "校验通过。请审阅差异后保存版本，再激活。"
          : "配置校验失败，请修改下方标记的问题。",
      );
    }
  }
  async function activate(revision: number, rollback = false) {
    const result = await postJson<{
      activation_id: number;
      state: string;
      restart_required: string[];
    }>(`api/v1/config/${rollback ? "rollback" : "activate"}`, {
      revision,
      expected_revision: workspace!.desired_revision,
    });
    const state = await reload();
    await refreshService();
    if (mounted.current) {
      if (saved?.id === revision) {
        setEditor(editorFromWorkspace(state, false));
        setSaved(null);
      }
      setInfo(
        `激活记录 #${result.activation_id}：${result.state === "applied" ? "已应用到实际运行代际" : `已保存期望版本，需重启 Daemon：${result.restart_required.join("、")}`}。`,
      );
    }
  }
  async function importFile(file: File) {
    if (file.size > 2 * 1024 * 1024) throw new Error("导入文件不能超过 2 MiB");
    const text = await file.text();
    if (mounted.current) {
      setEditor({ ...editorFromWorkspace(workspace!, false), toml: text });
      setValidation(null);
      setValidated(null);
      setSaved(null);
      setInfo("文件已载入编辑器。先校验和审阅差异，尚未保存或激活。");
    }
  }
  if (!workspace || !editor)
    return (
      <section className="panel p-8">
        <p role={error ? "alert" : "status"}>
          {error || "正在读取共享配置工作台…"}
        </p>
      </section>
    );
  const valid = Boolean(
    validation?.valid &&
    validated === editor &&
    editor.expected_revision === workspace.desired_revision &&
    editor.expected_draft_version === workspace.draft.version,
  );
  const previousRevision = workspace.revisions.find(
    (rev) => rev.id < workspace.running_revision,
  );
  return (
    <>
      {revisionLink && (
        <section
          className="panel panel-body mb-6 space-y-3"
          aria-label="关联配置版本详情"
        >
          <h2 className="font-semibold">关联版本 r{revisionLink}</h2>
          <p className="muted text-xs leading-6">
            此处只读展示脱敏版本内容。保存候选与激活分别执行。
          </p>
          {linkedError ? (
            <p role="alert" className="break-words text-sm text-console-danger">
              {linkedError}
            </p>
          ) : linkedRevision ? (
            <pre className="code-block max-h-96">{linkedRevision.toml}</pre>
          ) : (
            <p className="muted text-sm">正在读取关联版本…</p>
          )}
          <a className="text-xs text-console-accent-ink" href="./config.html">
            清除版本关联 →
          </a>
        </section>
      )}
      <div className="metric-grid">
        <Stat
          title="实际运行版本"
          value={`r${workspace.running_revision}`}
          detail="以当前进程实际代际为准"
          icon={Play}
        />
        <Stat
          title="期望版本"
          value={`r${workspace.desired_revision}`}
          detail={
            workspace.pending_restart.length
              ? "部分设置等待重启"
              : "期望与运行状态分别记录"
          }
          icon={GitBranch}
        />
        <Stat
          title="共享草稿"
          value={`v${workspace.draft.version}`}
          detail={`基于 r${workspace.draft.base_revision}，所有使用者共享`}
          icon={FileCode2}
        />
        <Stat
          title="排空代际"
          value={String(workspace.draining_generations)}
          detail="代理与 DNS 分别计数，在途工作按原配置完成"
          icon={Database}
        />
      </div>
      {previousRevision && (
        <div className="panel panel-body mt-3 flex flex-wrap items-center justify-between gap-2 text-xs">
          <span className="muted">
            当前生效 <strong>r{workspace.running_revision}</strong>，上一版本为{" "}
            <strong>r{previousRevision.id}</strong>
            {previousRevision.note ? `（${previousRevision.note}）` : ""}
          </span>
          <button
            type="button"
            className="btn"
            disabled={Boolean(pending)}
            onClick={() =>
              void run("rollback", () => activate(previousRevision.id, true))
            }
          >
            <RotateCcw size={14} aria-hidden="true" />
            快速回滚到 r{previousRevision.id}
          </button>
        </div>
      )}
      {workspace.pending_restart.length > 0 && (
        <p className="mt-5 rounded-xl border border-console-warning-border bg-console-warning-soft p-4 text-sm leading-7 text-console-warning">
          期望配置尚需重启：{workspace.pending_restart.join("、")}。当前仍运行 r
          {workspace.running_revision}，不会将保存成功显示为已运行。
        </p>
      )}
      {error && (
        <div
          role="alert"
          className="mt-5 rounded-xl bg-console-danger-soft p-4 text-sm leading-7 text-console-danger"
        >
          {error}
          <p>
            版本冲突时请重新载入并再次校验。操作结果以最新版本和激活记录为准。
          </p>
        </div>
      )}
      {info && (
        <p
          role="status"
          className="mt-5 text-sm leading-7 text-console-accent-ink"
        >
          {info}
        </p>
      )}
      <section className="panel mt-3 min-w-0">
        <div className="panel-header panel-toolbar">
          <div>
            <h2 className="font-semibold">共享配置编辑器</h2>
            <p className="muted mt-1 text-xs">
              TOML · 格式 v1 · 默认脱敏 · 写入携带期望版本
            </p>
          </div>
          <div className="flex flex-wrap gap-2">
            <button
              className="btn"
              disabled={Boolean(pending)}
              onClick={() => void run("reload", () => reloadEditor(true))}
            >
              <RefreshCw size={14} />
              重新载入草稿
            </button>
            <button
              className="btn"
              disabled={Boolean(pending)}
              onClick={() =>
                void run("load-desired", () => reloadEditor(false))
              }
            >
              载入期望配置
            </button>
            <button
              className="btn"
              disabled={Boolean(pending)}
              onClick={() => fileInput.current?.click()}
            >
              <Upload size={14} />
              导入文件
            </button>
            <input
              ref={fileInput}
              type="file"
              accept=".toml,text/plain"
              className="hidden"
              aria-label="导入 TOML 文件"
              onChange={(event) => {
                const file = event.target.files?.[0];
                if (file) void run("import", () => importFile(file));
                event.target.value = "";
              }}
            />
            <button
              className="btn"
              disabled={Boolean(pending)}
              onClick={() =>
                void run("export", async () => {
                  if (await saveConfiguration(workspace.desired_revision))
                    setInfo("已导出脱敏的期望配置。");
                })
              }
            >
              <Download size={14} />
              导出脱敏配置
            </button>
          </div>
        </div>
        <div className="panel-body">
          <label className="form-field">
            配置 TOML
            <textarea
              id="config-toml"
              spellCheck={false}
              value={editor.toml}
              disabled={Boolean(pending)}
              onChange={(event) => {
                setEditor({ ...editor, toml: event.target.value });
                setSaved(null);
              }}
              className="field editor-field min-h-[25rem]"
            />
          </label>
          <p className="muted mt-3 text-xs leading-6">
            [REDACTED] 仅保留同 ID
            已有上游凭据；新节点需填写实际凭据或不配置认证。导入的相对证书路径基于服务数据目录，文件须位于
            Daemon 主机。载入配置会替换编辑器中的未保存内容。
          </p>
          <div className="mt-4 flex flex-wrap items-center gap-3">
            <label className="sr-only" htmlFor="revision-note">
              版本说明
            </label>
            <input
              id="revision-note"
              value={note}
              onChange={(event) => setNote(event.target.value)}
              maxLength={64}
              placeholder="版本说明（最多 64 字）"
              className="field sm:w-auto"
            />
            <button
              className="btn"
              disabled={Boolean(pending)}
              onClick={() =>
                void run("draft", async () => {
                  const draft = await postJson<ConfigWorkspace["draft"]>(
                    "api/v1/config/draft",
                    body(),
                  );
                  await reload();
                  setEditor({
                    toml: draft.toml,
                    expected_revision: draft.base_revision,
                    expected_draft_version: draft.version,
                    use_draft_credentials: true,
                  });
                  setSaved(null);
                  setInfo("共享草稿已保存，尚未激活。");
                })
              }
            >
              <Save size={14} />
              保存草稿
            </button>
            <button
              className="btn"
              disabled={Boolean(pending)}
              onClick={() => void run("validate", validate)}
            >
              <CheckCheck size={14} />
              校验并预览
            </button>
            <button
              className="btn"
              disabled={Boolean(pending) || !valid}
              onClick={() =>
                void run("revision", async () => {
                  const revision = await postJson<ConfigRevision>(
                    "api/v1/config/revisions",
                    body(),
                  );
                  setSaved(revision);
                  await reload();
                  setInfo(`版本 r${revision.id} 已保存，尚未激活。`);
                })
              }
            >
              保存版本
            </button>
            {saved && (
              <button
                className="btn"
                disabled={Boolean(pending)}
                onClick={() => void run("activate", () => activate(saved.id))}
              >
                <Play size={14} />
                激活 r{saved.id}
              </button>
            )}
            {pending && (
              <span className="muted text-xs" role="status">
                操作进行中…
              </span>
            )}
          </div>
        </div>
      </section>
      {validation && (
        <section className="panel panel-body mt-3 min-w-0">
          <div className="flex items-center gap-3">
            <h2 className="font-semibold">校验与差异</h2>
            <Badge active={validation.valid}>
              {validation.valid ? "通过" : "未通过"}
            </Badge>
          </div>
          {validation.diagnostics.map((issue, index) => (
            <p key={index} className="mt-3 text-sm text-console-danger">
              {issue.path}
              {issue.line
                ? ` · 第 ${issue.line} 行，第 ${issue.column} 列`
                : ""}
              ：{issue.message}
            </p>
          ))}
          {validation.restart_required.length > 0 && (
            <p className="muted mt-3 text-sm">
              需重启：{validation.restart_required.join("、")}
            </p>
          )}
          {!validation.changes.length && validation.valid && (
            <p className="muted mt-3 text-sm">与实际配置没有字段差异。</p>
          )}
          <div className="mt-4 space-y-4">
            {validation.changes.map((change) => (
              <div
                key={change.path}
                className="rounded-xl border border-console-border p-4"
              >
                <p className="break-all font-mono text-xs">
                  {change.path} ·{" "}
                  {change.apply_mode === "restart" ? "需重启" : "在线激活"}
                </p>
                <div className="mt-3 grid gap-3 lg:grid-cols-2">
                  <pre className="max-h-52 overflow-auto rounded-lg bg-console-soft p-3 text-xs">
                    {preview(change.before)}
                  </pre>
                  <pre className="max-h-52 overflow-auto rounded-lg bg-console-accent-soft p-3 text-xs">
                    {preview(change.after)}
                  </pre>
                </div>
              </div>
            ))}
          </div>
          {validation.changes.length > 0 && (
            <p className="muted mt-3 text-xs">
              每项差异最多展示 5,000 字符，完整内容见编辑器和脱敏导出。
            </p>
          )}
        </section>
      )}
      <section className="panel mt-3 min-w-0">
        <div className="panel-header">
          <h2 className="font-semibold">配置版本</h2>
          <p className="muted mt-1 text-xs">
            最近 50 个保留版本；回滚仅允许已实际应用的版本，并重新验证兼容性。
          </p>
        </div>
        <div className="overflow-x-auto">
          <table className="w-full min-w-[680px] text-left text-sm">
            <thead className="muted border-b border-console-border text-xs">
              <tr>
                <th className="p-4">版本</th>
                <th className="p-4">说明 / 时间</th>
                <th className="p-4">实际应用</th>
                <th className="p-4">操作</th>
              </tr>
            </thead>
            <tbody>
              {workspace.revisions.map((revision) => (
                <tr
                  key={revision.id}
                  className="border-b border-console-border last:border-0"
                >
                  <td className="p-4">
                    <span className="font-mono">r{revision.id}</span>
                    {revision.id === workspace.desired_revision && (
                      <span className="ml-2 text-xs text-console-accent-ink">
                        期望
                      </span>
                    )}
                    {revision.id === workspace.running_revision && (
                      <span className="ml-2 text-xs text-console-success">
                        运行
                      </span>
                    )}
                  </td>
                  <td className="p-4">
                    <p>{revision.note}</p>
                    <p className="muted mt-1 text-xs">
                      {date(revision.created_at)}
                    </p>
                  </td>
                  <td className="p-4 text-xs">
                    {revision.applied_at
                      ? date(revision.applied_at)
                      : "尚未实际应用"}
                  </td>
                  <td className="p-4">
                    <div className="flex gap-2">
                      <button
                        className="btn"
                        disabled={Boolean(pending)}
                        onClick={() =>
                          void run("load", async () => {
                            const exported = await getJson<{ toml: string }>(
                              `api/v1/config/revisions/${revision.id}`,
                            );
                            setEditor({
                              ...editorFromWorkspace(workspace, false),
                              toml: exported.toml,
                            });
                            setValidation(null);
                            setValidated(null);
                            setSaved(null);
                            setInfo(
                              `r${revision.id} 已载入编辑器，尚未修改运行配置。`,
                            );
                          })
                        }
                      >
                        载入
                      </button>
                      {revision.id !== workspace.desired_revision &&
                        (revision.applied_at ||
                          revision.parent_id ===
                            workspace.desired_revision) && (
                          <button
                            className="btn"
                            aria-label={`激活版本 ${revision.id}`}
                            disabled={Boolean(pending)}
                            onClick={() =>
                              void run("activate", () => activate(revision.id))
                            }
                          >
                            <Play size={13} />
                            激活
                          </button>
                        )}
                      {revision.applied_at &&
                        revision.id !== workspace.desired_revision && (
                          <button
                            className="btn"
                            aria-label={`回滚版本 ${revision.id}`}
                            disabled={Boolean(pending)}
                            onClick={() =>
                              void run("rollback", () =>
                                activate(revision.id, true),
                              )
                            }
                          >
                            <RotateCcw size={13} />
                            回滚
                          </button>
                        )}
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>
      <div className="mt-3 grid gap-3 lg:grid-cols-2">
        <section className="panel min-w-0">
          <h2 className="panel-header">存储与激活记录</h2>
          <Details
            rows={[
              ["数据存储", workspace.storage_path ?? "临时内存，退出后丢弃"],
              ["启动参数覆盖", workspace.startup_overrides.join("、") || "无"],
              ["共享草稿更新时间", date(workspace.draft.updated_at)],
            ]}
          />
          <div className="panel-body space-y-3">
            {workspace.activations.slice(0, 8).map((activation) => (
              <p key={activation.id} className="break-all text-xs leading-6">
                #{activation.id} · r{activation.previous_revision} → r
                {activation.revision} · {activation.state}
                {activation.error_code ? ` · ${activation.error_code}` : ""}
              </p>
            ))}
          </div>
        </section>
        <section className="panel panel-body">
          <h2 className="font-semibold">激活影响</h2>
          <p className="muted mt-3 text-sm leading-7">
            代理入口、上游、资源限制和实例名称可在线激活。管理监听、管理 TLS
            和日志过滤需重启；期望版本会先保存，实际运行版本保持不变。监听或证书准备失败会保留旧运行代际。
          </p>
          <p className="muted mt-3 text-sm leading-7">
            已有连接保留原配置并排空，停止入口会终止该入口各代际的连接。激活过程由后台继续完成，离开页面后可通过记录确认结果。配置回滚只切换运行配置，不降级
            SQLite 表结构。
          </p>
        </section>
      </div>
    </>
  );
}
