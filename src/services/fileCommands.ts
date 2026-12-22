import { invoke } from "@tauri-apps/api/core";
import { renameEditorSnapshots } from "../components/editor/editorStateCache";
import { useEditorBufferStore } from "../store/editorBufferStore";
import { planTabRename, useEditorStore } from "../store/editorStore";
import { parentPathOf, useExplorerStore } from "../store/explorerStore";
import { reconcileFromWatcher, refreshDirectory } from "./editorCommands";

/// 文件树的增删改。失败时抛出后端的 { code, message }，由界面翻译展示。

export async function createEntry(sessionId: string, path: string, directory: boolean) {
  await invoke("create_session_entry", { sessionId, relativePath: path, directory });
  await refreshDirectory(sessionId, parentPathOf(path));
}

export async function renameEntry(sessionId: string, from: string, to: string) {
  await invoke("rename_session_entry", { sessionId, from, to });

  // 缓冲区和编辑器快照先迁移，再改标签：标签一消失，旧 id 名下的数据就会被清理
  const editor = useEditorStore.getState();
  const idMap = planTabRename(editor.tabsById, sessionId, from, to);
  renameEditorSnapshots(idMap);
  useEditorBufferStore.getState().renameBuffers(idMap);
  editor.renameTabs(idMap, from, to);

  useExplorerStore.getState().renamePath(sessionId, from, to);
  await Promise.all([...new Set([parentPathOf(from), parentPathOf(to)])].map((dir) => refreshDirectory(sessionId, dir)));
}

export async function trashEntry(sessionId: string, path: string) {
  await invoke("trash_session_entry", { sessionId, relativePath: path });

  // 有草稿的标签留着并标记为“已删除”，用户仍可复制或重新保存
  const { tabsById, closeTab } = useEditorStore.getState();
  const { buffersByTabId } = useEditorBufferStore.getState();
  Object.values(tabsById).forEach((tab) => {
    const affected = tab.sessionId === sessionId && (tab.path === path || tab.path.startsWith(`${path}/`));
    if (affected && tab.viewMode === "code" && !buffersByTabId[tab.id]?.dirty) closeTab(tab.id);
  });
  useExplorerStore.getState().forgetPath(sessionId, path);
  await Promise.all([
    refreshDirectory(sessionId, parentPathOf(path)),
    reconcileFromWatcher(sessionId, [path]),
  ]);
}

export async function revealInFileManager(sessionId: string, path: string) {
  await invoke("locate_session_entry", { sessionId, relativePath: path, reveal: true });
}

export async function copyAbsolutePath(sessionId: string, path: string) {
  const absolute = await invoke<string>("locate_session_entry", { sessionId, relativePath: path, reveal: false });
  await navigator.clipboard.writeText(absolute);
}
