import { invoke } from "@tauri-apps/api/core";
import { dropEditorSnapshots } from "../components/editor/editorStateCache";
import { useEditorBufferStore, type EditorDraft } from "../store/editorBufferStore";
import { useEditorStore } from "../store/editorStore";
import { clearFileIndex } from "../store/fileIndexStore";
import { useSessionStore } from "../store/sessionStore";
import { getDirtyEditorCount, reconcileFromWatcher } from "./editorCommands";
import { registerQuitGuard } from "./quitGuards";
import { onWatchBatch } from "./watchEvents";

/// 未保存草稿的跨重启备份，走 UI 状态文件而不是 localStorage，不占它的配额。
const DRAFTS_KEY = "code-bar-editor-drafts";
const DRAFT_WRITE_DELAY = 1000;
/// 按字符数计。超出的草稿不备份，但仍受关闭与退出确认保护。
const MAX_DRAFT_CHARS = 1_000_000;
const MAX_TOTAL_DRAFT_CHARS = 4_000_000;

interface PersistedDraft extends EditorDraft {
  sessionId: string;
  path: string;
}

function collectDrafts(): PersistedDraft[] {
  const { buffersByTabId } = useEditorBufferStore.getState();
  const drafts: PersistedDraft[] = [];
  let total = 0;
  // 倒序：预算不够时优先保留后打开的文件
  Object.values(useEditorStore.getState().tabsById).reverse().forEach((tab) => {
    const buffer = buffersByTabId[tab.id];
    if (!buffer?.dirty || buffer.content.length > MAX_DRAFT_CHARS) return;
    if (total + buffer.content.length > MAX_TOTAL_DRAFT_CHARS) return;
    total += buffer.content.length;
    const { content, versionToken, encoding, eol } = buffer;
    drafts.push({ sessionId: tab.sessionId, path: tab.path, content, versionToken, encoding, eol });
  });
  return drafts.reverse();
}

let lastWritten = "[]";
let writeTimer: number | null = null;
let writeQueue: Promise<unknown> = Promise.resolve();

function writeDrafts() {
  if (writeTimer !== null) window.clearTimeout(writeTimer);
  writeTimer = null;
  const value = JSON.stringify(collectDrafts());
  if (value === lastWritten) return;
  lastWritten = value;
  // 串行写入，避免先发的旧内容后落盘
  writeQueue = writeQueue
    .then(() => invoke("save_ui_state", { key: DRAFTS_KEY, value }))
    .catch((error) => {
      lastWritten = "";
      console.warn("[editor] draft backup failed", error);
    });
}

function scheduleDraftWrite() {
  writeTimer ??= window.setTimeout(writeDrafts, DRAFT_WRITE_DELAY);
}

function isDraft(value: unknown): value is PersistedDraft {
  const draft = value as Partial<PersistedDraft> | null;
  return typeof draft?.sessionId === "string" && typeof draft.path === "string" && typeof draft.content === "string";
}

async function restoreDrafts() {
  const states = await invoke<Record<string, string | null>>("load_ui_states", { keys: [DRAFTS_KEY] });
  const saved = states[DRAFTS_KEY];
  if (!saved) return;
  const parsed: unknown = JSON.parse(saved);
  if (!Array.isArray(parsed)) return;
  lastWritten = saved;
  parsed.filter(isDraft).forEach((draft) => {
    const editor = useEditorStore.getState();
    const tabId = editor.openFile(draft.sessionId, draft.path, false);
    if (useEditorBufferStore.getState().buffersByTabId[tabId]?.dirty) return;
    useEditorBufferStore.getState().restoreDraft(tabId, {
      content: draft.content,
      versionToken: draft.versionToken ?? null,
      encoding: draft.encoding ?? "utf-8",
      eol: draft.eol ?? "lf",
    });
  });
}

let started = false;

/// 在首次渲染前调用一次。
export function startEditorServices() {
  if (started) return;
  started = true;

  // 标签无论以何种方式消失（关闭、预览被替换、session 删除），名下的数据都在这里回收
  useEditorStore.subscribe((state, previous) => {
    if (state.tabsById === previous.tabsById) return;
    const removed = Object.keys(previous.tabsById).filter((id) => !(id in state.tabsById));
    if (removed.length === 0) return;
    dropEditorSnapshots(removed);
    useEditorBufferStore.getState().removeBuffers(removed);
    removed.forEach((id) => state.setReveal(id, null));
  });

  useSessionStore.subscribe((state, previous) => {
    if (state.sessions === previous.sessions) return;
    const present = new Set(state.sessions.map((session) => session.id));
    previous.sessions.forEach(({ id }) => {
      if (present.has(id)) return;
      useEditorStore.getState().removeSession(id);
      clearFileIndex(id);
    });
  });

  registerQuitGuard("editor", getDirtyEditorCount);
  if (!("__TAURI_INTERNALS__" in window)) return;

  onWatchBatch((sessionId, paths) => void reconcileFromWatcher(sessionId, paths));
  // 后台 session 没有监听器；回到窗口时补查一次
  window.addEventListener("focus", () => {
    const sessionIds = new Set(Object.values(useEditorStore.getState().tabsById).map((tab) => tab.sessionId));
    sessionIds.forEach((sessionId) => void reconcileFromWatcher(sessionId, []));
  });

  void restoreDrafts()
    .catch((error) => console.warn("[editor] draft restore failed", error))
    .finally(() => {
      // 恢复完成后才开始写，否则启动时的空状态会覆盖上次的备份
      useEditorBufferStore.subscribe(scheduleDraftWrite);
      window.addEventListener("pagehide", writeDrafts);
      scheduleDraftWrite();
    });
}
