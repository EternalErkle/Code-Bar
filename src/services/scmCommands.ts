import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { openDiff } from "./editorCommands";
import { buildRunnerContextEnv, getRunnerCliCommand } from "./runnerCommands";
import { type EditorTabScm, useEditorStore } from "../store/editorStore";
import {
  type ScmCommit,
  type ScmConflictPayload,
  type ScmEntryGroup,
  type ScmError,
  type ScmFileDiff,
  type ScmHunkAction,
  type ScmRepositoryState,
  type ScmSessionBranch,
  type ScmStatusEntry,
  type ScmStatusGroups,
  useScmStore,
} from "../store/scmStore";
import { type ClaudeSession, type DiffFile, useSessionStore } from "../store/sessionStore";
import { useWorkbenchStore } from "../store/workbenchStore";

interface ScmRefreshPayload extends ScmRepositoryState {
  groups: ScmStatusGroups;
  files: DiffFile[];
}

export interface ScmBranchEntry {
  name: string;
  remote: boolean;
  current: boolean;
  worktreePath: string | null;
}

export interface ScmStashEntry {
  id: string;
  title: string;
  createdAt: number;
}

export interface ScmPullRequest {
  url: string;
  outcome: "created" | "existing" | "browser";
  detail: string;
}

export type ScmResult<T> = { ok: true; value: T } | { ok: false; error: ScmError };

function getSession(sessionId: string) {
  return useSessionStore.getState().sessions.find((item) => item.id === sessionId) ?? null;
}

export function toScmError(raw: unknown): ScmError {
  if (raw && typeof raw === "object" && "code" in raw && typeof raw.code === "string") {
    const detail = "detail" in raw && typeof raw.detail === "string" ? raw.detail : "";
    return { code: raw.code, detail };
  }
  return { code: "unknown", detail: raw instanceof Error ? raw.message : String(raw) };
}

/// 会话目录之外的仓库文件只能查看差异，不能在编辑器中打开
export function isOutsideSession(path: string) {
  return path.startsWith("../");
}

// ── 刷新 ─────────────────────────────────────────────────────

const refreshSequence: Record<string, number> = {};
const lastPayload: Record<string, string> = {};
const lastBranchKey: Record<string, string> = {};

export async function refreshScm(sessionId: string) {
  const session = getSession(sessionId);
  if (!session) return;
  const sequence = (refreshSequence[sessionId] ?? 0) + 1;
  refreshSequence[sessionId] = sequence;
  const isStale = () => refreshSequence[sessionId] !== sequence || !getSession(sessionId);
  const { setFor } = useScmStore.getState();

  let payload: ScmRefreshPayload;
  try {
    payload = await invoke<ScmRefreshPayload>("scm_refresh", {
      workdir: session.workdir,
      baseBranch: session.baseBranch ?? null,
    });
  } catch (error) {
    if (!isStale()) setFor("refreshErrorBySessionId", sessionId, toScmError(error));
    return;
  }
  if (isStale()) return;

  setFor("refreshErrorBySessionId", sessionId, null);
  // 结果没有变化时保留原有对象，避免整棵文件树和改动列表跟着重渲染
  const serialized = JSON.stringify(payload);
  if (lastPayload[sessionId] !== serialized || !useScmStore.getState().repositoryBySessionId[sessionId]) {
    lastPayload[sessionId] = serialized;
    const { groups, files, ...repository } = payload;
    setFor("statusBySessionId", sessionId, groups);
    setFor("snapshotBySessionId", sessionId, { files, loadedAt: Date.now() });
    setFor("repositoryBySessionId", sessionId, repository);
  }
  setFor("revisionBySessionId", sessionId, (useScmStore.getState().revisionBySessionId[sessionId] ?? 0) + 1);

  await refreshSessionBranch(session, payload);
}

/// 提交列表只在分支或基础分支移动后才重新读取
async function refreshSessionBranch(session: ClaudeSession, repository: ScmRepositoryState) {
  const { setFor, sessionBranchBySessionId } = useScmStore.getState();
  const base = session.baseBranch;
  if (!base || !repository.mergeBase || repository.branch.name === base) {
    delete lastBranchKey[session.id];
    setFor("sessionBranchBySessionId", session.id, null);
    return;
  }
  const key = [base, repository.branch.head, repository.mergeBase, repository.baseHead].join(":");
  if (lastBranchKey[session.id] === key && sessionBranchBySessionId[session.id]) return;
  lastBranchKey[session.id] = key;
  try {
    const branch = await invoke<ScmSessionBranch>("scm_session_branch", {
      workdir: session.workdir,
      baseBranch: base,
    });
    if (lastBranchKey[session.id] === key) setFor("sessionBranchBySessionId", session.id, branch);
  } catch (error) {
    if (lastBranchKey[session.id] !== key) return;
    delete lastBranchKey[session.id];
    setFor("refreshErrorBySessionId", session.id, toScmError(error));
  }
}

export function setScmWatchError(sessionId: string, error: unknown) {
  useScmStore.getState().setFor("watchErrorBySessionId", sessionId, error == null ? null : toScmError(error));
}

// ── 操作 ─────────────────────────────────────────────────────

interface ActionContext {
  session: ClaudeSession;
  workdir: string;
  baseBranch: string | null;
  operationId: string;
}

/// 每个会话同一时间只跑一个操作。无论成败都会刷新：钩子可能改动文件，
/// 失败的合并会留下冲突。
async function runAction<T>(
  sessionId: string,
  name: string,
  task: (context: ActionContext) => Promise<T>,
  options: { cancellable?: boolean; progress?: boolean } = {},
): Promise<ScmResult<T>> {
  const session = getSession(sessionId);
  const { setFor, operationBySessionId } = useScmStore.getState();
  if (!session || operationBySessionId[sessionId]) {
    return { ok: false, error: { code: "busy", detail: "" } };
  }
  const operationId = crypto.randomUUID();
  setFor("operationBySessionId", sessionId, {
    id: operationId,
    name,
    cancellable: options.cancellable ?? false,
    progress: "",
  });
  setFor("errorBySessionId", sessionId, null);
  let stopListening: (() => void) | null = null;
  try {
    if (options.cancellable || options.progress) {
      stopListening = await listen<{ operationId: string; line: string }>("scm-operation-progress", ({ payload }) => {
        const operation = useScmStore.getState().operationBySessionId[sessionId];
        if (operation?.id !== operationId || payload.operationId !== operationId) return;
        setFor("operationBySessionId", sessionId, { ...operation, progress: payload.line });
      });
    }
    const value = await task({
      session,
      workdir: session.workdir,
      baseBranch: session.baseBranch ?? null,
      operationId,
    });
    return { ok: true, value };
  } catch (raw) {
    const error = toScmError(raw);
    if (error.code !== "cancelled") setFor("errorBySessionId", sessionId, error);
    return { ok: false, error };
  } finally {
    stopListening?.();
    setFor("operationBySessionId", sessionId, null);
    void refreshScm(sessionId);
  }
}

export function cancelScmOperation(sessionId: string) {
  const operation = useScmStore.getState().operationBySessionId[sessionId];
  if (operation) void invoke("scm_cancel_operation", { operationId: operation.id });
}

export function dismissScmError(sessionId: string) {
  useScmStore.getState().setFor("errorBySessionId", sessionId, null);
}

// ── 打开文件与差异 ───────────────────────────────────────────

export function openScmFileInEditor(sessionId: string, path: string, preview = true) {
  useEditorStore.getState().openFile(sessionId, path, preview);
  const workbench = useWorkbenchStore.getState();
  workbench.showScm(sessionId);
  workbench.setCenterSurface("editor");
}

export function openScmEntry(
  sessionId: string,
  group: ScmEntryGroup,
  file: { path: string; oldPath?: string | null },
  revision?: string,
) {
  if (group === "untracked" && !isOutsideSession(file.path)) {
    openScmFileInEditor(sessionId, file.path);
    return;
  }
  openDiff(sessionId, file.path, { group, oldPath: file.oldPath ?? null, revision: revision ?? null }, "focusNoScroll", "scm");
}

export function loadScmDiff(session: ClaudeSession, path: string, scm: EditorTabScm) {
  return invoke<ScmFileDiff>("scm_file_diff", {
    workdir: session.workdir,
    path,
    oldPath: scm.oldPath ?? null,
    group: scm.group,
    revision: scm.group === "committed" ? session.baseBranch ?? null : scm.revision ?? null,
  });
}

export function loadScmConflict(session: ClaudeSession, path: string) {
  return invoke<ScmConflictPayload>("scm_read_conflict", { workdir: session.workdir, path });
}

// ── 暂存、丢弃与提交 ─────────────────────────────────────────

/// 重命名要同时处理新旧两个路径，否则旧路径会以“已删除”留在暂存区
function pathsOf(entries: ScmStatusEntry[]) {
  return entries.flatMap((entry) => (entry.oldPath ? [entry.path, entry.oldPath] : [entry.path]));
}

export function stageScm(sessionId: string, entries: ScmStatusEntry[]) {
  return runAction(sessionId, "stage", ({ workdir }) =>
    invoke("scm_stage_paths", { workdir, paths: pathsOf(entries) }));
}

export function unstageScm(sessionId: string, entries: ScmStatusEntry[]) {
  return runAction(sessionId, "unstage", ({ workdir }) =>
    invoke("scm_unstage_paths", { workdir, paths: pathsOf(entries) }));
}

export function discardScm(sessionId: string, entries: ScmStatusEntry[], untracked: boolean) {
  return runAction(sessionId, "discard", ({ workdir }) =>
    invoke("scm_discard_paths", { workdir, paths: entries.map((entry) => entry.path), untracked }));
}

export function applyScmHunk(sessionId: string, path: string, oldPath: string | null, hunkId: string, action: ScmHunkAction) {
  return runAction(sessionId, action, ({ workdir }) =>
    invoke("scm_apply_hunk", { workdir, path, oldPath, hunkId, action }));
}

export async function commitScm(sessionId: string, options: { all: boolean; amend: boolean }) {
  const message = useScmStore.getState().commitMessageBySessionId[sessionId] ?? "";
  const result = await runAction(sessionId, "commit", ({ workdir, baseBranch, operationId }) =>
    invoke("scm_commit", { workdir, message, baseBranch, operationId, ...options }), { cancellable: true });
  if (result.ok && useScmStore.getState().commitMessageBySessionId[sessionId] === message) {
    useScmStore.getState().setFor("commitMessageBySessionId", sessionId, "");
  }
  return result;
}

export async function undoLastScmCommit(sessionId: string) {
  const result = await runAction(sessionId, "undo", ({ workdir, baseBranch }) =>
    invoke<string>("scm_undo_last_commit", { workdir, baseBranch }));
  const { commitMessageBySessionId, setFor } = useScmStore.getState();
  if (result.ok && !commitMessageBySessionId[sessionId]?.trim()) {
    setFor("commitMessageBySessionId", sessionId, result.value);
  }
  return result;
}

export async function generateScmMessage(sessionId: string) {
  const before = useScmStore.getState().commitMessageBySessionId[sessionId] ?? "";
  const result = await runAction(sessionId, "generate", ({ workdir, session, operationId }) =>
    invoke<string>("scm_generate_message", {
      workdir,
      runnerType: session.runner.type,
      cli: getRunnerCliCommand(session.runner),
      // CODE_BAR_* 会把这次调用的钩子事件算到会话头上
      env: buildRunnerContextEnv(session, session.runner).filter(([key]) => !key.startsWith("CODE_BAR_")),
      operationId,
    }), { cancellable: true });
  const { commitMessageBySessionId, setFor } = useScmStore.getState();
  // 等待期间用户可能已经开始自己写
  if (result.ok && (commitMessageBySessionId[sessionId] ?? "") === before) {
    setFor("commitMessageBySessionId", sessionId, result.value);
  }
  return result;
}

// ── 储藏 ─────────────────────────────────────────────────────

export function listScmStashes(session: ClaudeSession) {
  return invoke<ScmStashEntry[]>("scm_list_stashes", { workdir: session.workdir });
}

export async function stashScm(sessionId: string) {
  const message = useScmStore.getState().commitMessageBySessionId[sessionId] ?? "";
  return runAction(sessionId, "stash", ({ workdir }) => invoke("scm_stash_push", { workdir, message }));
}

export function applyScmStash(sessionId: string, id: string, action: "apply" | "pop" | "drop") {
  return runAction(sessionId, "stash", ({ workdir }) => invoke("scm_stash_action", { workdir, id, action }));
}

// ── 分支与远端 ───────────────────────────────────────────────

export function listScmBranches(session: ClaudeSession) {
  return invoke<ScmBranchEntry[]>("scm_list_branches", { workdir: session.workdir });
}

export function switchScmBranch(sessionId: string, branch: ScmBranchEntry) {
  return runAction(sessionId, "switch", ({ workdir }) =>
    invoke("scm_switch_branch", { workdir, name: branch.name, remote: branch.remote }));
}

export function createScmBranch(sessionId: string, name: string) {
  return runAction(sessionId, "switch", ({ workdir }) => invoke("scm_create_branch", { workdir, name }));
}

export function fetchScm(sessionId: string) {
  return runAction(sessionId, "fetch", ({ workdir, operationId }) =>
    invoke("scm_fetch", { workdir, operationId }), { cancellable: true });
}

export function pullScm(sessionId: string) {
  return runAction(sessionId, "pull", ({ workdir, operationId }) =>
    invoke("scm_pull", { workdir, operationId }), { cancellable: true });
}

export function pushScm(sessionId: string) {
  return runAction(sessionId, "push", ({ workdir, operationId }) =>
    invoke("scm_push", { workdir, operationId }), { cancellable: true });
}

export async function syncScm(sessionId: string) {
  const pulled = await pullScm(sessionId);
  return pulled.ok ? pushScm(sessionId) : pulled;
}

export function mergeScmIntoBase(sessionId: string) {
  return runAction(sessionId, "merge", ({ workdir, baseBranch, operationId }) =>
    invoke("scm_merge_into_base", { workdir, baseBranch, operationId }), { progress: true });
}

export function updateScmFromBase(sessionId: string) {
  return runAction(sessionId, "merge", ({ workdir, baseBranch, operationId }) =>
    invoke("scm_update_from_base", { workdir, baseBranch, operationId }), { progress: true });
}

export async function createScmPullRequest(
  sessionId: string,
  request: { baseBranch: string; title: string; body: string; draft: boolean },
) {
  const result = await runAction(sessionId, "pullRequest", ({ workdir, operationId }) =>
    invoke<ScmPullRequest>("scm_create_pull_request", { workdir, operationId, ...request }), { cancellable: true });
  if (result.ok) void openUrl(result.value.url).catch(() => {});
  return result;
}

// ── 冲突 ─────────────────────────────────────────────────────

export function resolveScmConflict(
  sessionId: string,
  path: string,
  strategy: "ours" | "theirs" | "working",
  allowMarkers = false,
) {
  return runAction(sessionId, "resolve", ({ workdir }) =>
    invoke("scm_resolve_conflict", { workdir, path, strategy, allowMarkers }));
}

/// 仍含冲突标记的文件会让整批停下，之前的文件保持已解决
export function resolveAllScmConflicts(sessionId: string, entries: ScmStatusEntry[]) {
  return runAction(sessionId, "resolve", async ({ workdir }) => {
    for (const entry of entries) {
      await invoke("scm_resolve_conflict", { workdir, path: entry.path, strategy: "working", allowMarkers: false })
        .catch((raw) => {
          const error = toScmError(raw);
          throw { ...error, detail: error.detail || entry.path };
        });
    }
  });
}

export function continueScmOperation(sessionId: string) {
  return runAction(sessionId, "continue", ({ workdir, operationId }) =>
    invoke("scm_continue_operation", { workdir, operationId }), { progress: true });
}

export function abortScmOperation(sessionId: string) {
  return runAction(sessionId, "abort", ({ workdir }) => invoke("scm_abort_operation", { workdir }));
}

// ── 历史 ─────────────────────────────────────────────────────

export function loadScmHistory(session: ClaudeSession, skip: number, limit: number) {
  return invoke<ScmCommit[]>("scm_history", { workdir: session.workdir, skip, limit });
}

export function loadScmCommitFiles(session: ClaudeSession, sha: string) {
  return invoke<DiffFile[]>("scm_commit_files", { workdir: session.workdir, sha });
}
