import { create } from "zustand";

export type WorkbenchSidebarSection = "sessions" | "explorer" | "scm";
export type WorkbenchCenterSurface = "session" | "editor" | "diff" | "welcome";

export type ExplorerView = "files" | "search";

interface WorkbenchStore {
  sidebarSection: WorkbenchSidebarSection;
  centerSurface: WorkbenchCenterSurface;
  focusedSessionId: string | null;
  /** Set by the tray; SessionList opens its form and clears it. */
  newSessionRequested: boolean;
  explorerView: ExplorerView;
  /// 搜索范围；空字符串表示整个 session
  searchDir: string;
  quickOpenSessionId: string | null;

  setSidebarSection: (section: WorkbenchSidebarSection) => void;
  setCenterSurface: (surface: WorkbenchCenterSurface) => void;
  focusSession: (sessionId: string | null) => void;
  showSessionSurface: (sessionId: string | null) => void;
  showExplorer: (sessionId: string) => void;
  showScm: (sessionId: string) => void;
  showExplorerFiles: () => void;
  showExplorerSearch: (sessionId: string, dir?: string) => void;
  setSearchDir: (dir: string) => void;
  setQuickOpenSession: (sessionId: string | null) => void;
  resetWorkbenchMode: () => void;
  requestNewSession: () => void;
  clearNewSessionRequest: () => void;
}

export const useWorkbenchStore = create<WorkbenchStore>()((set) => ({
  sidebarSection: "sessions",
  centerSurface: "welcome",
  focusedSessionId: null,
  newSessionRequested: false,
  explorerView: "files",
  searchDir: "",
  quickOpenSessionId: null,

  setSidebarSection: (section) => set({ sidebarSection: section }),
  setCenterSurface: (surface) => set({ centerSurface: surface }),
  focusSession: (sessionId) => set({ focusedSessionId: sessionId }),
  showSessionSurface: (sessionId) => set({
    sidebarSection: "sessions",
    centerSurface: "session",
    focusedSessionId: sessionId,
  }),
  showExplorer: (sessionId) => set({
    sidebarSection: "explorer",
    centerSurface: "editor",
    focusedSessionId: sessionId,
  }),
  showScm: (sessionId) => set({
    sidebarSection: "scm",
    centerSurface: "diff",
    focusedSessionId: sessionId,
  }),
  showExplorerFiles: () => set({ explorerView: "files" }),
  showExplorerSearch: (sessionId, dir = "") => set({
    sidebarSection: "explorer",
    centerSurface: "editor",
    focusedSessionId: sessionId,
    explorerView: "search",
    searchDir: dir,
  }),
  setSearchDir: (dir) => set({ searchDir: dir }),
  setQuickOpenSession: (sessionId) => set({ quickOpenSessionId: sessionId }),
  resetWorkbenchMode: () => set({
    sidebarSection: "sessions",
    centerSurface: "welcome",
    focusedSessionId: null,
  }),
  requestNewSession: () => set({ sidebarSection: "sessions", newSessionRequested: true }),
  clearNewSessionRequest: () => set({ newSessionRequested: false }),
}));
