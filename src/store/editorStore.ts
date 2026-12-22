import { create } from "zustand";
import { type ScmEntryGroup } from "./scmStore";

export type EditorViewMode = "code" | "diff";

/// 差异标签页自带来源。它决定显示哪一份 diff，以及允许哪些 hunk 操作。
export interface EditorTabScm {
  group: ScmEntryGroup;
  oldPath?: string | null;
  /// 仅用于 group 为 "commit" 时的提交 id
  revision?: string | null;
}

export interface EditorTab {
  id: string;
  sessionId: string;
  path: string;
  title: string;
  preview: boolean;
  pinned: boolean;
  viewMode: EditorViewMode;
  scm?: EditorTabScm;
}

export interface EditorGroup {
  id: string;
  sessionId: string;
  tabIds: string[];
  activeTabId: string | null;
}

/// 打开文件后要选中的范围。列为 UTF-16 偏移，行从 1 开始。
export interface EditorReveal {
  line: number;
  column: number;
  length: number;
}

interface EditorStore {
  tabsById: Record<string, EditorTab>;
  revealByTabId: Record<string, EditorReveal>;
  groupsById: Record<string, EditorGroup>;
  groupOrderBySessionId: Record<string, string[]>;
  activeGroupIdBySessionId: Record<string, string | null>;

  ensureSessionGroup: (sessionId: string) => string;
  openFile: (sessionId: string, path: string, preview?: boolean) => string;
  openDiff: (sessionId: string, path: string, scm: EditorTabScm) => string;
  closeTab: (tabId: string) => void;
  setActiveGroup: (sessionId: string, groupId: string) => void;
  setActiveTab: (groupId: string, tabId: string | null) => void;
  pinTab: (tabId: string) => void;
  reorderTabInGroup: (groupId: string, activeTabId: string, overTabId: string) => void;
  moveTabToGroup: (tabId: string, sourceGroupId: string, targetGroupId: string, index?: number) => void;
  splitGroupWithTab: (sourceGroupId: string, tabId: string, side: "left" | "right") => void;
  removeEmptyGroup: (groupId: string) => void;
  setReveal: (tabId: string, reveal: EditorReveal | null) => void;
  /// 文件或目录改名后迁移标签 id，参数来自 planTabRename。
  renameTabs: (idMap: Map<string, string>, oldPath: string, newPath: string) => void;
  removeSession: (sessionId: string) => void;
}

export function buildTabId(sessionId: string, path: string, viewMode: EditorViewMode) {
  return `${viewMode}:${sessionId}:${path}`;
}

/// 返回 oldPath 自身或其下路径改名后的结果；不受影响时返回 null。
export function renamedPath(path: string, oldPath: string, newPath: string) {
  if (path === oldPath) return newPath;
  return path.startsWith(`${oldPath}/`) ? `${newPath}${path.slice(oldPath.length)}` : null;
}

/// 目标路径已经开着标签时跳过，避免两个标签合并成同一个 id 而丢掉其中一份草稿。
export function planTabRename(tabsById: Record<string, EditorTab>, sessionId: string, oldPath: string, newPath: string) {
  const idMap = new Map<string, string>();
  Object.values(tabsById).forEach((tab) => {
    // A diff tab describes a git state, so a rename in the working tree does not move it.
    if (tab.sessionId !== sessionId || tab.viewMode === "diff") return;
    const path = renamedPath(tab.path, oldPath, newPath);
    if (!path) return;
    const id = buildTabId(sessionId, path, tab.viewMode);
    if (!tabsById[id]) idMap.set(tab.id, id);
  });
  return idMap;
}

export function buildDiffTabId(sessionId: string, path: string, scm: EditorTabScm) {
  return `diff:${sessionId}:${scm.group}:${scm.revision ?? ""}:${path}`;
}

function buildGroupId(sessionId: string) {
  return `group:${sessionId}:${Date.now().toString(36)}:${Math.random().toString(36).slice(2, 8)}`;
}

function titleFromPath(path: string) {
  const parts = path.split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

function createEditorGroup(sessionId: string): EditorGroup {
  return {
    id: buildGroupId(sessionId),
    sessionId,
    tabIds: [],
    activeTabId: null,
  };
}

function getSessionGroupIds(
  groupsById: Record<string, EditorGroup>,
  groupOrderBySessionId: Record<string, string[]>,
  sessionId: string
) {
  return (groupOrderBySessionId[sessionId] ?? []).filter((groupId) => groupsById[groupId]?.sessionId === sessionId);
}

export function getSessionEditorGroupIds(
  groupsById: Record<string, EditorGroup>,
  groupOrderBySessionId: Record<string, string[]>,
  sessionId: string
) {
  return getSessionGroupIds(groupsById, groupOrderBySessionId, sessionId);
}

export function getSessionEditorTabIds(
  groupsById: Record<string, EditorGroup>,
  groupOrderBySessionId: Record<string, string[]>,
  sessionId: string
) {
  return getSessionGroupIds(groupsById, groupOrderBySessionId, sessionId).flatMap((groupId) => groupsById[groupId]?.tabIds ?? []);
}

export function findEditorGroupIdByTabId(groupsById: Record<string, EditorGroup>, tabId: string) {
  return Object.values(groupsById).find((group) => group.tabIds.includes(tabId))?.id ?? null;
}

function clampInsertIndex(length: number, index?: number) {
  if (typeof index !== "number" || Number.isNaN(index)) return length;
  return Math.max(0, Math.min(index, length));
}

function pickFallbackTabId(tabIds: string[], removedIndex: number) {
  return tabIds[Math.max(0, removedIndex - 1)] ?? tabIds[removedIndex] ?? tabIds[tabIds.length - 1] ?? null;
}

function moveIdToIndex(ids: string[], activeId: string, overId: string) {
  const activeIndex = ids.indexOf(activeId);
  const overIndex = ids.indexOf(overId);
  if (activeIndex === -1 || overIndex === -1 || activeIndex === overIndex) return ids;
  const nextIds = [...ids];
  const [movedId] = nextIds.splice(activeIndex, 1);
  if (!movedId) return ids;
  nextIds.splice(overIndex, 0, movedId);
  return nextIds;
}

function normalizeSessionGroups(
  groupsById: Record<string, EditorGroup>,
  groupOrderBySessionId: Record<string, string[]>,
  activeGroupIdBySessionId: Record<string, string | null>,
  sessionId: string
) {
  let groupIds = getSessionGroupIds(groupsById, groupOrderBySessionId, sessionId);
  if (groupIds.length === 0) {
    const group = createEditorGroup(sessionId);
    groupsById[group.id] = group;
    groupIds = [group.id];
    groupOrderBySessionId[sessionId] = groupIds;
    activeGroupIdBySessionId[sessionId] = group.id;
    return group.id;
  }

  const activeGroupId = activeGroupIdBySessionId[sessionId];
  if (!activeGroupId || !groupIds.includes(activeGroupId)) {
    activeGroupIdBySessionId[sessionId] = groupIds[0] ?? null;
  }
  return activeGroupIdBySessionId[sessionId] ?? groupIds[0] ?? null;
}

function removeGroupIfPossible(
  groupsById: Record<string, EditorGroup>,
  groupOrderBySessionId: Record<string, string[]>,
  activeGroupIdBySessionId: Record<string, string | null>,
  groupId: string
) {
  const group = groupsById[groupId];
  if (!group || group.tabIds.length > 0) return;

  const sessionId = group.sessionId;
  const groupIds = getSessionGroupIds(groupsById, groupOrderBySessionId, sessionId);
  if (groupIds.length <= 1) {
    groupsById[groupId] = { ...group, activeTabId: null };
    activeGroupIdBySessionId[sessionId] = groupId;
    return;
  }

  const groupIndex = groupIds.indexOf(groupId);
  const nextGroupIds = groupIds.filter((id) => id !== groupId);
  delete groupsById[groupId];
  groupOrderBySessionId[sessionId] = nextGroupIds;

  if (activeGroupIdBySessionId[sessionId] === groupId || !nextGroupIds.includes(activeGroupIdBySessionId[sessionId] ?? "")) {
    activeGroupIdBySessionId[sessionId] = nextGroupIds[Math.max(0, groupIndex - 1)] ?? nextGroupIds[0] ?? null;
  }
}

export const useEditorStore = create<EditorStore>()((set, get) => ({
  tabsById: {},
  revealByTabId: {},
  groupsById: {},
  groupOrderBySessionId: {},
  activeGroupIdBySessionId: {},

  ensureSessionGroup: (sessionId) => {
    let ensuredGroupId = "";
    set((state) => {
      const groupsById = { ...state.groupsById };
      const groupOrderBySessionId = { ...state.groupOrderBySessionId };
      const activeGroupIdBySessionId = { ...state.activeGroupIdBySessionId };
      ensuredGroupId = normalizeSessionGroups(groupsById, groupOrderBySessionId, activeGroupIdBySessionId, sessionId) ?? "";
      return { groupsById, groupOrderBySessionId, activeGroupIdBySessionId };
    });
    return ensuredGroupId;
  },

  openFile: (sessionId, path, preview = true) => {
    const tabId = buildTabId(sessionId, path, "code");
    const state = get();
    const tabsById = { ...state.tabsById };
    const groupsById = { ...state.groupsById };
    const groupOrderBySessionId = { ...state.groupOrderBySessionId };
    const activeGroupIdBySessionId = { ...state.activeGroupIdBySessionId };
    const activeGroupId = normalizeSessionGroups(groupsById, groupOrderBySessionId, activeGroupIdBySessionId, sessionId);
    if (!activeGroupId) return tabId;

    const existing = tabsById[tabId];
    if (existing) {
      const existingGroupId = findEditorGroupIdByTabId(groupsById, tabId) ?? activeGroupId;
      const existingGroup = groupsById[existingGroupId];
      if (existingGroup) {
        groupsById[existingGroupId] = { ...existingGroup, activeTabId: tabId };
        activeGroupIdBySessionId[sessionId] = existingGroupId;
      }
      if (!preview && existing.preview) {
        tabsById[tabId] = { ...existing, preview: false, pinned: true };
      }
      set({ tabsById, groupsById, groupOrderBySessionId, activeGroupIdBySessionId });
      return tabId;
    }

    const targetGroup = groupsById[activeGroupId];
    if (!targetGroup) return tabId;
    const nextTargetGroup = { ...targetGroup, tabIds: [...targetGroup.tabIds] };
    const previewTabId = preview
      ? nextTargetGroup.tabIds.find((id) => tabsById[id]?.preview)
      : undefined;

    if (previewTabId) {
      delete tabsById[previewTabId];
      nextTargetGroup.tabIds = nextTargetGroup.tabIds.filter((id) => id !== previewTabId);
    }

    tabsById[tabId] = {
      id: tabId,
      sessionId,
      path,
      title: titleFromPath(path),
      preview,
      pinned: !preview,
      viewMode: "code",
    };
    nextTargetGroup.tabIds.push(tabId);
    nextTargetGroup.activeTabId = tabId;
    groupsById[activeGroupId] = nextTargetGroup;
    activeGroupIdBySessionId[sessionId] = activeGroupId;

    set({ tabsById, groupsById, groupOrderBySessionId, activeGroupIdBySessionId });
    return tabId;
  },

  openDiff: (sessionId, path, scm) => {
    const tabId = buildDiffTabId(sessionId, path, scm);
    const state = get();
    const tabsById = { ...state.tabsById };
    const groupsById = { ...state.groupsById };
    const groupOrderBySessionId = { ...state.groupOrderBySessionId };
    const activeGroupIdBySessionId = { ...state.activeGroupIdBySessionId };
    const activeGroupId = normalizeSessionGroups(groupsById, groupOrderBySessionId, activeGroupIdBySessionId, sessionId);
    if (!activeGroupId) return tabId;

    const existing = tabsById[tabId];
    if (existing) {
      const existingGroupId = findEditorGroupIdByTabId(groupsById, tabId) ?? activeGroupId;
      const existingGroup = groupsById[existingGroupId];
      if (existingGroup) {
        groupsById[existingGroupId] = { ...existingGroup, activeTabId: tabId };
        activeGroupIdBySessionId[sessionId] = existingGroupId;
      }
      set({ groupsById, groupOrderBySessionId, activeGroupIdBySessionId });
      return tabId;
    }

    const targetGroup = groupsById[activeGroupId];
    if (!targetGroup) return tabId;
    // 逐个浏览改动时复用同一个预览差异标签；不动代码标签，它们可能带有草稿。
    const previewTabId = targetGroup.tabIds.find((id) => tabsById[id]?.preview && tabsById[id]?.viewMode === "diff");
    if (previewTabId) delete tabsById[previewTabId];
    tabsById[tabId] = {
      id: tabId,
      sessionId,
      path,
      title: titleFromPath(path),
      preview: true,
      pinned: false,
      viewMode: "diff",
      scm,
    };
    groupsById[activeGroupId] = {
      ...targetGroup,
      tabIds: [...targetGroup.tabIds.filter((id) => id !== previewTabId), tabId],
      activeTabId: tabId,
    };
    activeGroupIdBySessionId[sessionId] = activeGroupId;

    set({ tabsById, groupsById, groupOrderBySessionId, activeGroupIdBySessionId });
    return tabId;
  },

  closeTab: (tabId) => set((state) => {
    const closingTab = state.tabsById[tabId];
    if (!closingTab) return {};

    const tabsById = { ...state.tabsById };
    const groupsById = { ...state.groupsById };
    const groupOrderBySessionId = { ...state.groupOrderBySessionId };
    const activeGroupIdBySessionId = { ...state.activeGroupIdBySessionId };
    const groupId = findEditorGroupIdByTabId(groupsById, tabId);
    delete tabsById[tabId];

    if (!groupId || !groupsById[groupId]) {
      return { tabsById };
    }

    const group = groupsById[groupId];
    const tabIndex = group.tabIds.indexOf(tabId);
    const nextTabIds = group.tabIds.filter((id) => id !== tabId);
    groupsById[groupId] = {
      ...group,
      tabIds: nextTabIds,
      activeTabId: group.activeTabId === tabId ? pickFallbackTabId(nextTabIds, tabIndex) : group.activeTabId,
    };

    removeGroupIfPossible(groupsById, groupOrderBySessionId, activeGroupIdBySessionId, groupId);
    normalizeSessionGroups(groupsById, groupOrderBySessionId, activeGroupIdBySessionId, closingTab.sessionId);

    return { tabsById, groupsById, groupOrderBySessionId, activeGroupIdBySessionId };
  }),

  setActiveGroup: (sessionId, groupId) => set((state) => {
    const group = state.groupsById[groupId];
    if (!group || group.sessionId !== sessionId) return {};
    if (state.activeGroupIdBySessionId[sessionId] === groupId) return {};
    return {
      activeGroupIdBySessionId: {
        ...state.activeGroupIdBySessionId,
        [sessionId]: groupId,
      },
    };
  }),

  setActiveTab: (groupId, tabId) => set((state) => {
    const group = state.groupsById[groupId];
    if (!group) return {};
    if (tabId && !group.tabIds.includes(tabId)) return {};
    if (group.activeTabId === tabId && state.activeGroupIdBySessionId[group.sessionId] === groupId) return {};
    return {
      groupsById: {
        ...state.groupsById,
        [groupId]: {
          ...group,
          activeTabId: tabId,
        },
      },
      activeGroupIdBySessionId: {
        ...state.activeGroupIdBySessionId,
        [group.sessionId]: groupId,
      },
    };
  }),

  pinTab: (tabId) => set((state) => {
    const tab = state.tabsById[tabId];
    if (!tab || (!tab.preview && tab.pinned)) return {};
    return {
      tabsById: {
        ...state.tabsById,
        [tabId]: {
          ...tab,
          preview: false,
          pinned: true,
        },
      },
    };
  }),

  reorderTabInGroup: (groupId, activeTabId, overTabId) => set((state) => {
    if (activeTabId === overTabId) return {};
    const group = state.groupsById[groupId];
    if (!group || !group.tabIds.includes(activeTabId) || !group.tabIds.includes(overTabId)) return {};
    const nextTabIds = moveIdToIndex(group.tabIds, activeTabId, overTabId);
    if (nextTabIds === group.tabIds) return {};
    return {
      groupsById: {
        ...state.groupsById,
        [groupId]: {
          ...group,
          tabIds: nextTabIds,
        },
      },
      activeGroupIdBySessionId: {
        ...state.activeGroupIdBySessionId,
        [group.sessionId]: groupId,
      },
    };
  }),

  moveTabToGroup: (tabId, sourceGroupId, targetGroupId, index) => set((state) => {
    if (sourceGroupId === targetGroupId) return {};
    const sourceGroup = state.groupsById[sourceGroupId];
    const targetGroup = state.groupsById[targetGroupId];
    if (!sourceGroup || !targetGroup || sourceGroup.sessionId !== targetGroup.sessionId) return {};
    if (!sourceGroup.tabIds.includes(tabId)) return {};

    const groupsById = { ...state.groupsById };
    const groupOrderBySessionId = { ...state.groupOrderBySessionId };
    const activeGroupIdBySessionId = { ...state.activeGroupIdBySessionId };
    const sourceTabIndex = sourceGroup.tabIds.indexOf(tabId);
    const nextSourceTabIds = sourceGroup.tabIds.filter((id) => id !== tabId);
    const nextTargetTabIds = targetGroup.tabIds.filter((id) => id !== tabId);
    nextTargetTabIds.splice(clampInsertIndex(nextTargetTabIds.length, index), 0, tabId);

    groupsById[sourceGroupId] = {
      ...sourceGroup,
      tabIds: nextSourceTabIds,
      activeTabId: sourceGroup.activeTabId === tabId ? pickFallbackTabId(nextSourceTabIds, sourceTabIndex) : sourceGroup.activeTabId,
    };
    groupsById[targetGroupId] = {
      ...targetGroup,
      tabIds: nextTargetTabIds,
      activeTabId: tabId,
    };
    activeGroupIdBySessionId[sourceGroup.sessionId] = targetGroupId;

    removeGroupIfPossible(groupsById, groupOrderBySessionId, activeGroupIdBySessionId, sourceGroupId);
    normalizeSessionGroups(groupsById, groupOrderBySessionId, activeGroupIdBySessionId, sourceGroup.sessionId);

    return { groupsById, groupOrderBySessionId, activeGroupIdBySessionId };
  }),

  splitGroupWithTab: (sourceGroupId, tabId, side) => set((state) => {
    const sourceGroup = state.groupsById[sourceGroupId];
    if (!sourceGroup || !sourceGroup.tabIds.includes(tabId)) return {};
    const sessionId = sourceGroup.sessionId;
    const sessionGroupIds = getSessionGroupIds(state.groupsById, state.groupOrderBySessionId, sessionId);
    if (sessionGroupIds.length >= 2) return {};

    const groupsById = { ...state.groupsById };
    const groupOrderBySessionId = { ...state.groupOrderBySessionId };
    const activeGroupIdBySessionId = { ...state.activeGroupIdBySessionId };
    const sourceTabIndex = sourceGroup.tabIds.indexOf(tabId);
    const nextSourceTabIds = sourceGroup.tabIds.filter((id) => id !== tabId);
    const nextSourceGroup: EditorGroup = {
      ...sourceGroup,
      tabIds: nextSourceTabIds,
      activeTabId: sourceGroup.activeTabId === tabId ? pickFallbackTabId(nextSourceTabIds, sourceTabIndex) : sourceGroup.activeTabId,
    };
    const nextGroup = createEditorGroup(sessionId);
    nextGroup.tabIds = [tabId];
    nextGroup.activeTabId = tabId;

    groupsById[sourceGroupId] = nextSourceGroup;
    groupsById[nextGroup.id] = nextGroup;

    const sourceIndex = sessionGroupIds.indexOf(sourceGroupId);
    const nextGroupIds = [...sessionGroupIds];
    nextGroupIds.splice(side === "left" ? sourceIndex : sourceIndex + 1, 0, nextGroup.id);
    groupOrderBySessionId[sessionId] = nextGroupIds;
    activeGroupIdBySessionId[sessionId] = nextGroup.id;

    return { groupsById, groupOrderBySessionId, activeGroupIdBySessionId };
  }),

  removeEmptyGroup: (groupId) => set((state) => {
    const group = state.groupsById[groupId];
    if (!group || group.tabIds.length > 0) return {};

    const groupsById = { ...state.groupsById };
    const groupOrderBySessionId = { ...state.groupOrderBySessionId };
    const activeGroupIdBySessionId = { ...state.activeGroupIdBySessionId };
    removeGroupIfPossible(groupsById, groupOrderBySessionId, activeGroupIdBySessionId, groupId);
    normalizeSessionGroups(groupsById, groupOrderBySessionId, activeGroupIdBySessionId, group.sessionId);
    return { groupsById, groupOrderBySessionId, activeGroupIdBySessionId };
  }),

  setReveal: (tabId, reveal) => set((state) => {
    if (!reveal && !state.revealByTabId[tabId]) return {};
    const revealByTabId = { ...state.revealByTabId };
    if (reveal) revealByTabId[tabId] = reveal;
    else delete revealByTabId[tabId];
    return { revealByTabId };
  }),

  renameTabs: (idMap, oldPath, newPath) => set((state) => {
    if (idMap.size === 0) return {};
    const tabsById = Object.fromEntries(Object.entries(state.tabsById).map(([id, tab]) => {
      const nextId = idMap.get(id);
      if (!nextId) return [id, tab];
      const path = renamedPath(tab.path, oldPath, newPath) ?? tab.path;
      return [nextId, { ...tab, id: nextId, path, title: titleFromPath(path) }];
    }));
    const groupsById = Object.fromEntries(Object.entries(state.groupsById).map(([id, group]) => {
      if (!group.tabIds.some((tabId) => idMap.has(tabId))) return [id, group];
      return [id, {
        ...group,
        tabIds: group.tabIds.map((tabId) => idMap.get(tabId) ?? tabId),
        activeTabId: group.activeTabId ? idMap.get(group.activeTabId) ?? group.activeTabId : null,
      }];
    }));
    return { tabsById, groupsById };
  }),

  removeSession: (sessionId) => set((state) => {
    const { [sessionId]: _order, ...groupOrderBySessionId } = state.groupOrderBySessionId;
    const { [sessionId]: _active, ...activeGroupIdBySessionId } = state.activeGroupIdBySessionId;
    return {
      tabsById: Object.fromEntries(Object.entries(state.tabsById).filter(([, tab]) => tab.sessionId !== sessionId)),
      groupsById: Object.fromEntries(Object.entries(state.groupsById).filter(([, group]) => group.sessionId !== sessionId)),
      groupOrderBySessionId,
      activeGroupIdBySessionId,
    };
  }),
}));
