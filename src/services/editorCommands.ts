import { invoke } from "@tauri-apps/api/core";
import { askChoice } from "../components/ui/ChoiceDialog";
import { getI18n } from "../i18n/config";
import { useEditorBufferStore, type EditorBufferState, type EditorDiskSnapshot } from "../store/editorBufferStore";
import { useEditorStore, type EditorReveal, type EditorTabScm } from "../store/editorStore";
import { type ExplorerEntry, type ExplorerRevealMode, parentPathOf, useExplorerStore, visibleDirectories } from "../store/explorerStore";
import { useSessionStore } from "../store/sessionStore";
import { useWorkbenchStore } from "../store/workbenchStore";
import { describeFileError, toFileError } from "./fileErrors";

interface SessionFileWriteResult {
  versionToken: string | null;
}

interface SessionFileStat {
  path: string;
  versionToken: string | null;
}

interface SessionDirectoryListResult {
  entries: ExplorerEntry[];
  truncated: boolean;
}

export function collectAncestorDirs(path: string) {
  const parts = path.split("/").filter(Boolean);
  const dirs: string[] = [];
  for (let index = 0; index < parts.length - 1; index += 1) {
    dirs.push(parts.slice(0, index + 1).join("/"));
  }
  return dirs;
}

export type ExplorerSelectMode = ExplorerRevealMode;
export type ExplorerSelectSource = "explorer" | "editor" | "editor-tabs" | "scm" | "command";

const suppressedEditorRevealBySession = new Set<string>();

function shouldAutoRevealExplorerPath(
  _sessionId: string,
  _path: string,
  reveal: ExplorerSelectMode,
  source: ExplorerSelectSource,
) {
  if (reveal === "force") return "force" as const;
  if (reveal === false) return false;
  if (source === "explorer") {
    return false;
  }
  if (source === "scm") {
    return "focusNoScroll" as const;
  }
  return reveal;
}

export function selectExplorerPath(sessionId: string, path: string, reveal: ExplorerSelectMode = true, source: ExplorerSelectSource = "explorer") {
  const finalReveal = shouldAutoRevealExplorerPath(sessionId, path, reveal, source);
  const explorerStore = useExplorerStore.getState();
  const currentExpanded = explorerStore.expandedDirsBySession[sessionId] ?? [];
  const ancestors = collectAncestorDirs(path);
  const shouldExpandAncestors = finalReveal === true || finalReveal === "force" || finalReveal === "focusNoScroll";
  if (shouldExpandAncestors) {
    const missing = ancestors.filter((dir) => !currentExpanded.includes(dir));
    if (missing.length > 0) {
      explorerStore.setExpandedDirs(sessionId, [...currentExpanded, ...missing]);
    }
  }
  explorerStore.setSelectedPath(sessionId, path, finalReveal);
}

export function revealExplorerPath(sessionId: string, path: string, reveal: ExplorerSelectMode = true, source: ExplorerSelectSource = "explorer") {
  // 位于会话目录之外的仓库文件，不在文件树里
  if (path.startsWith("../")) return;
  selectExplorerPath(sessionId, path, reveal, source);
}

export function suppressNextEditorReveal(sessionId: string) {
  suppressedEditorRevealBySession.add(sessionId);
}

export function consumeSuppressedEditorReveal(sessionId: string) {
  if (!suppressedEditorRevealBySession.has(sessionId)) {
    return false;
  }
  suppressedEditorRevealBySession.delete(sessionId);
  return true;
}

export function openFile(sessionId: string, path: string, preview = true, reveal: ExplorerSelectMode = true, source: ExplorerSelectSource = "explorer") {
  if (source === "explorer") {
    suppressNextEditorReveal(sessionId);
  }
  const tabId = useEditorStore.getState().openFile(sessionId, path, preview);
  revealExplorerPath(sessionId, path, reveal, source);
  useWorkbenchStore.getState().showExplorer(sessionId);
  return tabId;
}

export function openDiff(sessionId: string, path: string, scm: EditorTabScm, reveal: ExplorerSelectMode = true, source: ExplorerSelectSource = "explorer") {
  if (source === "explorer") {
    suppressNextEditorReveal(sessionId);
  }
  const tabId = useEditorStore.getState().openDiff(sessionId, path, scm);
  revealExplorerPath(sessionId, path, reveal, source);
  useWorkbenchStore.getState().showScm(sessionId);
  return tabId;
}

export function openFileAt(sessionId: string, path: string, reveal: EditorReveal, preview = true) {
  const tabId = openFile(sessionId, path, preview, true, "command");
  useEditorStore.getState().setReveal(tabId, reveal);
}

function getCodeTab(tabId: string) {
  const tab = useEditorStore.getState().tabsById[tabId];
  return tab?.viewMode === "code" ? tab : null;
}

function getBuffer(tabId: string): EditorBufferState | undefined {
  return useEditorBufferStore.getState().buffersByTabId[tabId];
}

/// 读取进行中又收到重新加载请求的标签：当前这次可能读到的是旧内容
const reloadAfterLoad = new Set<string>();

/// 未保存的草稿默认保留，并与新读到的磁盘内容比对；`discardDraft` 则以磁盘为准。
export async function loadFile(tabId: string, { force = false, discardDraft = false } = {}): Promise<void> {
  const tab = getCodeTab(tabId);
  if (!tab) return;
  const buffer = getBuffer(tabId);
  if (buffer?.loading) {
    if (force) reloadAfterLoad.add(tabId);
    return;
  }
  if (buffer?.loaded && !force) return;

  const store = useEditorBufferStore.getState();
  store.startLoading(tabId);
  try {
    const snapshot = await invoke<EditorDiskSnapshot>("read_session_file", {
      sessionId: tab.sessionId,
      relativePath: tab.path,
    });
    store.applyDiskSnapshot(tabId, {
      content: snapshot.content,
      versionToken: snapshot.versionToken,
      isBinary: snapshot.isBinary,
      missing: snapshot.missing,
      encoding: snapshot.encoding,
      eol: snapshot.eol,
      readOnlyReason: snapshot.readOnlyReason,
    }, discardDraft);
  } catch (error) {
    store.patchBuffer(tabId, { loading: false, loadError: describeFileError(error) });
  }
  if (reloadAfterLoad.delete(tabId)) await loadFile(tabId, { force: true });
}

/// 返回 true 表示磁盘上已经是编辑器里的内容。
/// `overwrite` 用于用户明确选择覆盖外部修改：先取当前版本，再以它为基准保存。
export async function saveTab(tabId: string, { overwrite = false } = {}): Promise<boolean> {
  const tab = getCodeTab(tabId);
  const buffer = getBuffer(tabId);
  if (!tab || !buffer || buffer.saving || buffer.isBinary || buffer.readOnlyReason) return false;
  if (!buffer.dirty && !overwrite) return true;

  const store = useEditorBufferStore.getState();
  store.patchBuffer(tabId, { saving: true, saveError: null });
  try {
    let expectedVersionToken = buffer.versionToken;
    if (overwrite) {
      const [stat] = await invoke<SessionFileStat[]>("stat_session_files", {
        sessionId: tab.sessionId,
        relativePaths: [tab.path],
      });
      expectedVersionToken = stat?.versionToken ?? null;
    }
    const payload = await invoke<SessionFileWriteResult>("write_session_file", {
      sessionId: tab.sessionId,
      relativePath: tab.path,
      content: buffer.content,
      encoding: buffer.encoding,
      eol: buffer.eol,
      expectedVersionToken,
    });
    store.markSaved(tabId, buffer.content, payload.versionToken);
    // 保存期间仍在进行的读取可能拿到旧内容，完成后需要再读一次
    if (getBuffer(tabId)?.loading) reloadAfterLoad.add(tabId);
    if (expectedVersionToken === null) void refreshDirectory(tab.sessionId, parentPathOf(tab.path));
  } catch (error) {
    const { code } = toFileError(error);
    if (code === "changed" || code === "deleted") {
      // 冲突不是错误：重新读取磁盘版本，由编辑器给出比较 / 重新加载 / 覆盖
      store.patchBuffer(tabId, { saving: false });
      await loadFile(tabId, { force: true });
    } else {
      store.patchBuffer(tabId, { saving: false, saveError: describeFileError(error) });
      return false;
    }
  }
  return getBuffer(tabId)?.dirty === false;
}

export function editDraft(tabId: string, content: string) {
  useEditorBufferStore.getState().updateDraft(tabId, content);
  // 预览标签会被下一次单击替换，动过手的文件不能跟着消失
  useEditorStore.getState().pinTab(tabId);
}

/// 外部改动后同步已打开的文件：干净的重新加载，有草稿的标记为冲突。
/// `paths` 为空时检查该 session 的全部已打开文件。
export async function reconcileFromWatcher(sessionId: string, paths: string[]): Promise<void> {
  const tabs = Object.values(useEditorStore.getState().tabsById).filter((tab) => {
    if (tab.sessionId !== sessionId || tab.viewMode !== "code") return false;
    const buffer = getBuffer(tab.id);
    if (!buffer || buffer.saving || (!buffer.loaded && !buffer.loading)) return false;
    return paths.length === 0 || paths.some((path) => tab.path === path || tab.path.startsWith(`${path}/`));
  });
  if (tabs.length === 0) return;

  let stats: SessionFileStat[];
  try {
    stats = await invoke<SessionFileStat[]>("stat_session_files", {
      sessionId,
      relativePaths: tabs.map((tab) => tab.path),
    });
  } catch {
    // 目录可能正在被删除或重建；下一次事件或窗口聚焦时会再检查
    return;
  }
  await Promise.all(tabs.map(async (tab, index) => {
    const buffer = getBuffer(tab.id);
    if (!buffer || buffer.saving) return;
    if (!buffer.loading && buffer.diskVersionToken === (stats[index]?.versionToken ?? null)) return;
    await loadFile(tab.id, { force: true });
  }));
}

export function getDirtyEditorCount(
  ids = useSessionStore.getState().sessions.map((session) => session.id),
): number {
  const sessionIds = new Set(ids);
  const { tabsById } = useEditorStore.getState();
  return Object.entries(useEditorBufferStore.getState().buffersByTabId)
    .filter(([tabId, buffer]) => buffer.dirty && sessionIds.has(tabsById[tabId]?.sessionId ?? ""))
    .length;
}

/// 有未保存内容时先询问。返回 false 表示标签仍然开着。
export async function closeTab(tabId: string): Promise<boolean> {
  const tab = useEditorStore.getState().tabsById[tabId];
  if (!tab) return true;
  if (getBuffer(tabId)?.dirty) {
    const { t } = getI18n();
    const choice = await askChoice({
      title: t("editor.closeDirtyTitle", { title: tab.title }),
      message: t("editor.closeDirtyMessage"),
      choices: [
        { id: "save", label: t("common.save"), tone: "primary" },
        { id: "discard", label: t("editor.discard"), tone: "danger" },
        { id: "cancel", label: t("common.cancel") },
      ],
    });
    if (choice !== "save" && choice !== "discard") return false;
    if (choice === "save" && !(await saveTab(tabId))) return false;
  }
  useEditorStore.getState().closeTab(tabId);
  return true;
}

export async function loadDirectory(sessionId: string, dir = "") {
  const store = useExplorerStore.getState();
  store.setDirectoryLoading(sessionId, dir);
  try {
    const payload = await invoke<SessionDirectoryListResult>("list_session_directory", {
      sessionId,
      relativePath: dir,
    });
    store.setDirectoryEntries(sessionId, dir, payload.entries, payload.truncated);
  } catch (error) {
    if (dir && toFileError(error).code === "not-found") {
      store.forgetPath(sessionId, dir);
      return;
    }
    store.setDirectoryError(sessionId, dir, describeFileError(error));
  }
}

function normalizeDirs(dirs: string[]) {
  return [...new Set(dirs.map((dir) => dir.trim().replace(/^\/+|\/+$/g, "")))];
}

/// 只有文件树正在显示时才有目录缓存；否则没有需要刷新的内容。
export function getVisibleExplorerDirectories(sessionId: string) {
  const explorer = useExplorerStore.getState();
  if (!explorer.directoriesBySession[sessionId]) return new Set<string>();
  return visibleDirectories(explorer.expandedDirsBySession[sessionId] ?? []);
}

export async function reloadVisibleDirectories(sessionId: string) {
  await Promise.all([...getVisibleExplorerDirectories(sessionId)].map((dir) => loadDirectory(sessionId, dir)));
}

export function filterVisibleExplorerDirectories(sessionId: string, dirs: string[]) {
  const visibleDirs = getVisibleExplorerDirectories(sessionId);
  return normalizeDirs(dirs).filter((dir) => visibleDirs.has(dir));
}

export async function reloadExplorerDirectories(sessionId: string, dirs: string[]) {
  await Promise.all(filterVisibleExplorerDirectories(sessionId, dirs).map((dir) => loadDirectory(sessionId, dir)));
}

/// 本应用改动某个目录后调用：可见则重新读取，已缓存但不可见则作废。
export async function refreshDirectory(sessionId: string, dir: string) {
  useExplorerStore.getState().applyWatcherEvent(sessionId, { eventType: "batch", paths: [dir] });
  await reloadExplorerDirectories(sessionId, [dir]);
}
