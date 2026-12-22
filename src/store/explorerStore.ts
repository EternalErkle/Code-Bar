import { create } from "zustand";
import { renamedPath } from "./editorStore";

export interface ExplorerEntry {
  name: string;
  path: string;
  kind: "file" | "dir";
  ignored?: boolean;
}

export interface ExplorerDirectory {
  /// null 表示从未成功加载
  entries: ExplorerEntry[] | null;
  loading: boolean;
  error: string | null;
  truncated: boolean;
}

export interface ExplorerWatcherEvent {
  eventType: "create" | "delete" | "rename" | "change" | "git" | "batch";
  paths: string[];
  pathKinds?: Record<string, ExplorerEntry["kind"]>;
  renamePairs?: Array<{ oldPath: string; newPath: string }>;
}

export type ExplorerRow =
  | {
      type: "entry";
      key: string;
      entry: ExplorerEntry;
      depth: number;
      parentPath: string;
      ignored: boolean;
      loading: boolean;
    }
  | { type: "message"; key: string; depth: number; message: "error" | "truncated"; detail: string };

export type ExplorerRevealMode = false | true | "force" | "focusNoScroll";

interface ExplorerStore {
  /// 只保存当前显示的 session 的目录；切走时由 releaseDirectories 释放
  directoriesBySession: Record<string, Record<string, ExplorerDirectory>>;
  expandedDirsBySession: Record<string, string[]>;
  selectedPathBySession: Record<string, string | null>;
  /// 一次性的滚动请求。每次请求都是新对象，消费方据此判断是否已处理过。
  revealBySession: Record<string, { path: string; force: boolean } | undefined>;
  showIgnored: boolean;

  setShowIgnored: (showIgnored: boolean) => void;
  setExpandedDirs: (sessionId: string, dirs: string[]) => void;
  toggleDir: (sessionId: string, dir: string) => void;
  setSelectedPath: (sessionId: string, path: string | null, reveal?: ExplorerRevealMode) => void;
  setDirectoryLoading: (sessionId: string, dir: string) => void;
  setDirectoryEntries: (sessionId: string, dir: string, entries: ExplorerEntry[], truncated: boolean) => void;
  setDirectoryError: (sessionId: string, dir: string, error: string) => void;
  /// 目录已不存在：连同其下的缓存与展开状态一起移除
  forgetPath: (sessionId: string, path: string) => void;
  renamePath: (sessionId: string, oldPath: string, newPath: string) => void;
  /// 让受影响但当前不可见的目录缓存失效，下次展开时重新读取。
  /// 可见目录由调用方重新加载。
  applyWatcherEvent: (sessionId: string, event: ExplorerWatcherEvent) => void;
  releaseDirectories: (sessionId: string) => void;
  removeSessionData: (sessionId: string) => void;
}

/// 每个 session 缓存的目录数上限；只淘汰已折叠的目录
const MAX_CACHED_DIRECTORIES = 300;
const SHOW_IGNORED_KEY = "code-bar-explorer-show-ignored";
const EMPTY_DIRS: string[] = [];
const EMPTY_DIRECTORY: ExplorerDirectory = { entries: null, loading: false, error: null, truncated: false };

export function parentPathOf(path: string) {
  const index = path.lastIndexOf("/");
  return index === -1 ? "" : path.slice(0, index);
}

export function joinPath(dir: string, name: string) {
  return dir ? `${dir}/${name}` : name;
}

function isSameOrInside(path: string, dir: string) {
  return path === dir || path.startsWith(`${dir}/`);
}

/// 根目录，以及所有祖先都展开着的目录
export function visibleDirectories(expandedDirs: string[]) {
  const expanded = new Set(expandedDirs);
  const visible = new Set([""]);
  expandedDirs.forEach((dir) => {
    let parent = parentPathOf(dir);
    while (parent && expanded.has(parent)) parent = parentPathOf(parent);
    if (!parent) visible.add(dir);
  });
  return visible;
}

export function buildExplorerRows(
  directories: Record<string, ExplorerDirectory> | undefined,
  expandedDirs: Set<string>,
  showIgnored: boolean,
): ExplorerRow[] {
  const rows: ExplorerRow[] = [];
  const walk = (dir: string, depth: number, parentIgnored: boolean) => {
    const directory = directories?.[dir];
    if (!directory) return;
    directory.entries?.forEach((entry) => {
      const ignored = parentIgnored || !!entry.ignored;
      if (ignored && !showIgnored) return;
      const isDir = entry.kind === "dir";
      rows.push({
        type: "entry",
        key: entry.path,
        entry,
        depth,
        parentPath: dir,
        ignored,
        loading: isDir && !!directories?.[entry.path]?.loading,
      });
      if (isDir && expandedDirs.has(entry.path)) walk(entry.path, depth + 1, ignored);
    });
    if (directory.error) {
      rows.push({ type: "message", key: `error:${dir}`, depth, message: "error", detail: directory.error });
    } else if (directory.truncated) {
      rows.push({ type: "message", key: `truncated:${dir}`, depth, message: "truncated", detail: "" });
    }
  };
  walk("", 0, false);
  return rows;
}

function readShowIgnored() {
  try {
    return window.localStorage.getItem(SHOW_IGNORED_KEY) !== "false";
  } catch {
    return true;
  }
}

function without<V>(record: Record<string, V>, key: string): Record<string, V> {
  if (!(key in record)) return record;
  const next = { ...record };
  delete next[key];
  return next;
}

export const useExplorerStore = create<ExplorerStore>()((set) => {
  const updateDirectory = (sessionId: string, dir: string, patch: Partial<ExplorerDirectory>) =>
    set((state) => {
      const current = state.directoriesBySession[sessionId] ?? {};
      // 读取期间缓存已被释放或作废：迟到的结果不能让旧目录复活
      if (!patch.loading && !current[dir]) return {};
      const directories = { ...current, [dir]: { ...(current[dir] ?? EMPTY_DIRECTORY), ...patch } };
      let excess = Object.keys(directories).length - MAX_CACHED_DIRECTORIES;
      if (excess > 0) {
        const visible = visibleDirectories(state.expandedDirsBySession[sessionId] ?? EMPTY_DIRS);
        for (const key of Object.keys(directories)) {
          if (excess <= 0) break;
          if (key === dir || visible.has(key)) continue;
          delete directories[key];
          excess -= 1;
        }
      }
      return { directoriesBySession: { ...state.directoriesBySession, [sessionId]: directories } };
    });

  return {
    directoriesBySession: {},
    expandedDirsBySession: {},
    selectedPathBySession: {},
    revealBySession: {},
    showIgnored: readShowIgnored(),

    setShowIgnored: (showIgnored) => {
      try {
        window.localStorage.setItem(SHOW_IGNORED_KEY, String(showIgnored));
      } catch {
        // 只是显示偏好，存不下就只在本次生效
      }
      set({ showIgnored });
    },

    setExpandedDirs: (sessionId, dirs) => set((state) => ({
      expandedDirsBySession: { ...state.expandedDirsBySession, [sessionId]: [...new Set(dirs)].sort() },
    })),

    toggleDir: (sessionId, dir) => set((state) => {
      const current = state.expandedDirsBySession[sessionId] ?? EMPTY_DIRS;
      const next = current.includes(dir) ? current.filter((item) => item !== dir) : [...current, dir].sort();
      return { expandedDirsBySession: { ...state.expandedDirsBySession, [sessionId]: next } };
    }),

    setSelectedPath: (sessionId, path, reveal = true) => set((state) => ({
      selectedPathBySession: { ...state.selectedPathBySession, [sessionId]: path },
      ...(path && (reveal === true || reveal === "force")
        ? { revealBySession: { ...state.revealBySession, [sessionId]: { path, force: reveal === "force" } } }
        : {}),
    })),

    setDirectoryLoading: (sessionId, dir) => updateDirectory(sessionId, dir, { loading: true }),

    setDirectoryEntries: (sessionId, dir, entries, truncated) =>
      updateDirectory(sessionId, dir, { entries, truncated, loading: false, error: null }),

    setDirectoryError: (sessionId, dir, error) =>
      updateDirectory(sessionId, dir, { error, loading: false }),

    forgetPath: (sessionId, path) => set((state) => {
      const selected = state.selectedPathBySession[sessionId];
      return {
        directoriesBySession: {
          ...state.directoriesBySession,
          [sessionId]: Object.fromEntries(
            Object.entries(state.directoriesBySession[sessionId] ?? {}).filter(([dir]) => !isSameOrInside(dir, path)),
          ),
        },
        expandedDirsBySession: {
          ...state.expandedDirsBySession,
          [sessionId]: (state.expandedDirsBySession[sessionId] ?? EMPTY_DIRS).filter((dir) => !isSameOrInside(dir, path)),
        },
        ...(selected && isSameOrInside(selected, path)
          ? { selectedPathBySession: { ...state.selectedPathBySession, [sessionId]: null } }
          : {}),
      };
    }),

    renamePath: (sessionId, oldPath, newPath) => set((state) => {
      const move = (path: string) => renamedPath(path, oldPath, newPath) ?? path;
      const selected = state.selectedPathBySession[sessionId] ?? null;
      return {
        // 移动过的目录重新读取即可，不必改写缓存里的每个条目
        directoriesBySession: {
          ...state.directoriesBySession,
          [sessionId]: Object.fromEntries(
            Object.entries(state.directoriesBySession[sessionId] ?? {}).filter(([dir]) => !isSameOrInside(dir, oldPath)),
          ),
        },
        expandedDirsBySession: {
          ...state.expandedDirsBySession,
          [sessionId]: (state.expandedDirsBySession[sessionId] ?? EMPTY_DIRS).map(move).sort(),
        },
        selectedPathBySession: { ...state.selectedPathBySession, [sessionId]: selected && move(selected) },
      };
    }),

    applyWatcherEvent: (sessionId, event) => set((state) => {
      const directories = state.directoriesBySession[sessionId];
      if (!directories || event.eventType === "change" || event.eventType === "git") return {};
      const visible = visibleDirectories(state.expandedDirsBySession[sessionId] ?? EMPTY_DIRS);
      const stale = event.paths
        .flatMap((path) => [path, parentPathOf(path)])
        .filter((dir) => dir in directories && !visible.has(dir));
      if (stale.length === 0) return {};
      const next = { ...directories };
      stale.forEach((dir) => delete next[dir]);
      return { directoriesBySession: { ...state.directoriesBySession, [sessionId]: next } };
    }),

    releaseDirectories: (sessionId) => set((state) => ({
      directoriesBySession: without(state.directoriesBySession, sessionId),
    })),

    removeSessionData: (sessionId) => set((state) => ({
      directoriesBySession: without(state.directoriesBySession, sessionId),
      expandedDirsBySession: without(state.expandedDirsBySession, sessionId),
      selectedPathBySession: without(state.selectedPathBySession, sessionId),
      revealBySession: without(state.revealBySession, sessionId),
    })),
  };
});
