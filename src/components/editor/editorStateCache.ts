import type { EditorState, StateEffect } from "@codemirror/state";

/// 标签切走后保留的编辑器状态：撤销历史、光标、折叠与滚动位置。
/// 只引用类型，避免把 CodeMirror 拉进首屏 chunk。
export interface EditorSnapshot {
  state: EditorState;
  scroll: StateEffect<unknown> | null;
}

/// 标签正在显示时登记的是“从视图现取”的函数，卸载时才换成固定快照，
/// 因此改名等操作随时能拿到最新状态。
type SnapshotSource = () => EditorSnapshot;

const sources = new Map<string, SnapshotSource>();

export function getEditorSnapshot(tabId: string): EditorSnapshot | null {
  return sources.get(tabId)?.() ?? null;
}

export function registerLiveEditor(tabId: string, source: SnapshotSource): () => void {
  sources.set(tabId, source);
  return () => {
    // 标签已关闭或已改名时登记不在了，不能重新写回
    if (sources.get(tabId) !== source) return;
    const snapshot = source();
    sources.set(tabId, () => snapshot);
  };
}

export function renameEditorSnapshots(idMap: Map<string, string>) {
  idMap.forEach((nextId, id) => {
    const snapshot = sources.get(id)?.();
    sources.delete(id);
    if (snapshot) sources.set(nextId, () => snapshot);
  });
}

export function dropEditorSnapshots(tabIds: string[]) {
  tabIds.forEach((id) => sources.delete(id));
}
