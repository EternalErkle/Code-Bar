import { create } from "zustand";

export type TextEncodingName = "utf-8" | "utf-8-bom" | "utf-16le" | "utf-16be";
export type LineEndingName = "lf" | "crlf" | "mixed";
/// 未保存的草稿与磁盘的关系；干净的缓冲区只会是 synced 或 deleted。
export type DiskState = "synced" | "changed" | "deleted";

export interface EditorDiskSnapshot {
  content: string;
  versionToken: string | null;
  isBinary: boolean;
  missing: boolean;
  encoding: TextEncodingName;
  eol: LineEndingName;
  readOnlyReason: "large" | "encoding" | null;
}

export interface EditorBufferState {
  content: string;
  /// 最近一次读到的磁盘内容
  originalContent: string;
  /// 草稿所基于的版本，保存时用它检测冲突
  versionToken: string | null;
  /// originalContent 对应的版本
  diskVersionToken: string | null;
  diskState: DiskState;
  loaded: boolean;
  loading: boolean;
  saving: boolean;
  dirty: boolean;
  loadError: string | null;
  saveError: string | null;
  isBinary: boolean;
  missing: boolean;
  encoding: TextEncodingName;
  eol: LineEndingName;
  readOnlyReason: "large" | "encoding" | null;
}

export type EditorDraft = Pick<EditorBufferState, "content" | "versionToken" | "encoding" | "eol">;

interface EditorBufferStore {
  buffersByTabId: Record<string, EditorBufferState>;

  /// 只更新已存在的缓冲区：标签关闭后才返回的异步结果不能让它复活。
  patchBuffer: (tabId: string, patch: Partial<EditorBufferState>) => void;
  startLoading: (tabId: string) => void;
  applyDiskSnapshot: (tabId: string, snapshot: EditorDiskSnapshot, discardDraft: boolean) => void;
  restoreDraft: (tabId: string, draft: EditorDraft) => void;
  updateDraft: (tabId: string, content: string) => void;
  markSaved: (tabId: string, content: string, versionToken: string | null) => void;
  renameBuffers: (idMap: Map<string, string>) => void;
  removeBuffers: (tabIds: string[]) => void;
}

function defaultBufferState(): EditorBufferState {
  return {
    content: "",
    originalContent: "",
    versionToken: null,
    diskVersionToken: null,
    diskState: "synced",
    loaded: false,
    loading: false,
    saving: false,
    dirty: false,
    loadError: null,
    saveError: null,
    isBinary: false,
    missing: false,
    encoding: "utf-8",
    eol: "lf",
    readOnlyReason: null,
  };
}

function withDiskSnapshot(
  current: EditorBufferState,
  snapshot: EditorDiskSnapshot,
  discardDraft: boolean,
): EditorBufferState {
  const settled = { ...current, loading: false, loaded: true, loadError: null };
  const keepDraft = current.dirty && !discardDraft;

  if (snapshot.missing) {
    const hasText = keepDraft || (current.loaded && !current.missing && !current.isBinary);
    if (!hasText) {
      return { ...settled, ...snapshot, originalContent: "", diskVersionToken: null, diskState: "synced", dirty: false, saveError: null };
    }
    // 文件被删但还有内容可看：保留文本，由用户决定重新创建还是关闭
    return { ...settled, diskVersionToken: null, diskState: "deleted" };
  }

  if (!keepDraft) {
    return {
      ...settled,
      ...snapshot,
      originalContent: snapshot.content,
      diskVersionToken: snapshot.versionToken,
      diskState: "synced",
      dirty: false,
      saveError: null,
    };
  }

  const disk = { diskVersionToken: snapshot.versionToken, missing: false };
  if (!snapshot.isBinary && snapshot.content === current.content) {
    return {
      ...settled,
      ...disk,
      originalContent: snapshot.content,
      versionToken: snapshot.versionToken,
      diskState: "synced",
      dirty: false,
      saveError: null,
      encoding: snapshot.encoding,
      eol: snapshot.eol,
    };
  }
  return {
    ...settled,
    ...disk,
    originalContent: snapshot.content,
    diskState: snapshot.versionToken === current.versionToken ? "synced" : "changed",
  };
}

export const useEditorBufferStore = create<EditorBufferStore>()((set) => {
  const update = (tabId: string, next: (current: EditorBufferState) => EditorBufferState) =>
    set((state) => {
      const current = state.buffersByTabId[tabId];
      if (!current) return {};
      return { buffersByTabId: { ...state.buffersByTabId, [tabId]: next(current) } };
    });

  return {
    buffersByTabId: {},

    patchBuffer: (tabId, patch) => update(tabId, (current) => ({ ...current, ...patch })),

    startLoading: (tabId) => set((state) => ({
      buffersByTabId: {
        ...state.buffersByTabId,
        [tabId]: {
          ...(state.buffersByTabId[tabId] ?? defaultBufferState()),
          loading: true,
          loadError: null,
        },
      },
    })),

    applyDiskSnapshot: (tabId, snapshot, discardDraft) =>
      update(tabId, (current) => withDiskSnapshot(current, snapshot, discardDraft)),

    // loaded 保持 false：标签第一次显示时再读磁盘，与草稿比对
    restoreDraft: (tabId, draft) => set((state) => ({
      buffersByTabId: {
        ...state.buffersByTabId,
        [tabId]: { ...defaultBufferState(), ...draft, dirty: true },
      },
    })),

    updateDraft: (tabId, content) => update(tabId, (current) => {
      const dirty = !current.loaded || content !== current.originalContent;
      const next = { ...current, content, dirty };
      if (!dirty && current.diskState === "changed") {
        // 手动改回了磁盘上的内容，冲突自然消失
        return { ...next, diskState: "synced", versionToken: current.diskVersionToken };
      }
      return next;
    }),

    // 保存期间可能又输入了内容：只更新基线，不动 content
    markSaved: (tabId, content, versionToken) => update(tabId, (current) => ({
      ...current,
      originalContent: content,
      versionToken,
      diskVersionToken: versionToken,
      diskState: "synced",
      loaded: true,
      saving: false,
      dirty: current.content !== content,
      loadError: null,
      saveError: null,
      missing: false,
    })),

    renameBuffers: (idMap) => set((state) => ({
      buffersByTabId: Object.fromEntries(
        Object.entries(state.buffersByTabId).map(([id, buffer]) => {
          const nextId = idMap.get(id);
          // 进行中的读写仍指向旧 id，不会再回来清除标志
          return nextId ? [nextId, { ...buffer, loading: false, saving: false }] : [id, buffer];
        }),
      ),
    })),

    removeBuffers: (tabIds) => set((state) => {
      const present = tabIds.filter((id) => id in state.buffersByTabId);
      if (present.length === 0) return {};
      const buffersByTabId = { ...state.buffersByTabId };
      present.forEach((id) => delete buffersByTabId[id]);
      return { buffersByTabId };
    }),
  };
});
