import { useMemo } from "react";
import { create } from "zustand";
import { createJSONStorage, persist } from "zustand/middleware";
import { isSameFolder } from "../services/paths";
import { mirroredPersistStorage } from "./persistStorage";
import type { SessionIsolation } from "./sessionStore";

export const WORKSPACE_COLORS = [
  { id: "blue",   hex: "#3b82f6" },
  { id: "green",  hex: "#22c55e" },
  { id: "purple", hex: "#a855f7" },
  { id: "orange", hex: "#f97316" },
  { id: "red",    hex: "#ef4444" },
  { id: "yellow", hex: "#eab308" },
  { id: "gray",   hex: "#6b7280" },
] as const;

export type WorkspaceColorId = typeof WORKSPACE_COLORS[number]["id"];

export function getWorkspaceColor(id: WorkspaceColorId): string {
  return WORKSPACE_COLORS.find((c) => c.id === id)?.hex ?? "#6b7280";
}

export interface Workspace {
  id: string;
  name: string;
  path: string;
  /// Further repositories of the project. `path` is the main one.
  extraRepos?: string[];
  color: WorkspaceColorId;
  createdAt: number;
  order: number;
  /// 新建 session 时预选的隔离方式与基础分支
  defaultIsolation?: Exclude<SessionIsolation, "existing">;
  defaultBaseBranch?: string;
  /// Claude keeps its memory in the project folder instead of its own. Missing means yes.
  projectMemory?: boolean;
  /// Ids of the MCP servers that sessions start. Missing means all of them.
  mcpServers?: string[];
}

/// Every repository of a project, the main one first.
export function projectRepos(workspace: Workspace): string[] {
  return [workspace.path, ...(workspace.extraRepos ?? [])];
}

interface WorkspaceStore {
  workspaces: Workspace[];
  activeWorkspaceId: string | null;
  addWorkspace: (path: string, name?: string, color?: WorkspaceColorId) => string;
  removeWorkspace: (id: string) => void;
  setActiveWorkspace: (id: string) => void;
  bringToFront: (id: string) => void;
  addRepo: (id: string, path: string) => void;
  /// Without the main repository, the next one takes its place. The last one stays.
  removeRepo: (id: string, path: string) => void;
  updateWorkspace: (id: string, patch: Partial<Pick<Workspace, "name" | "color" | "defaultIsolation" | "defaultBaseBranch" | "projectMemory" | "mcpServers">>) => void;
}

let _wid = Date.now();
function makeId() { return String(_wid++); }

export function pathBasename(p: string): string {
  return p.split(/[\\/]/).filter(Boolean).pop() ?? p;
}

const COLOR_CYCLE: WorkspaceColorId[] = ["blue", "green", "purple", "orange", "red", "yellow"];
let _colorIdx = 0;
function nextColor(): WorkspaceColorId {
  return COLOR_CYCLE[_colorIdx++ % COLOR_CYCLE.length];
}

export const useWorkspaceStore = create<WorkspaceStore>()(
  persist(
    (set) => ({
      workspaces: [],
      activeWorkspaceId: null,

      addWorkspace: (path, name, color) => {
        const id = makeId();
        const ws: Workspace = {
          id,
          name: name || pathBasename(path),
          path,
          color: color ?? nextColor(),
          createdAt: Date.now(),
          order: 0,
        };
        set((state) => {
          const updated = state.workspaces.map((w) => ({ ...w, order: w.order + 1 }));
          return { workspaces: [ws, ...updated], activeWorkspaceId: id };
        });
        return id;
      },

      removeWorkspace: (id) =>
        set((state) => {
          const workspaces = state.workspaces.filter((w) => w.id !== id);
          const activeWorkspaceId =
            state.activeWorkspaceId === id
              ? (workspaces[0]?.id ?? null)
              : state.activeWorkspaceId;
          return { workspaces, activeWorkspaceId };
        }),

      setActiveWorkspace: (id) => set({ activeWorkspaceId: id }),

      bringToFront: (id) =>
        set((state) => {
          const sorted = [...state.workspaces].sort((a, b) => a.order - b.order);
          const target = sorted.find((w) => w.id === id);
          if (!target) return {};
          const rest = sorted.filter((w) => w.id !== id);
          const reordered = [
            { ...target, order: 0 },
            ...rest.map((w, i) => ({ ...w, order: i + 1 })),
          ];
          return { workspaces: reordered, activeWorkspaceId: id };
        }),

      addRepo: (id, path) =>
        set((state) => ({
          workspaces: state.workspaces.map((w) =>
            w.id === id && !projectRepos(w).some((repo) => isSameFolder(repo, path))
              ? { ...w, extraRepos: [...(w.extraRepos ?? []), path] }
              : w
          ),
        })),

      removeRepo: (id, path) =>
        set((state) => ({
          workspaces: state.workspaces.map((w) => {
            const [main, ...extraRepos] = projectRepos(w).filter((repo) => !isSameFolder(repo, path));
            return w.id === id && main ? { ...w, path: main, extraRepos } : w;
          }),
        })),

      updateWorkspace: (id, patch) =>
        set((state) => ({
          workspaces: state.workspaces.map((w) =>
            w.id === id ? { ...w, ...patch } : w
          ),
        })),
    }),
    {
      name: "code-bar-workspaces",
      storage: createJSONStorage(() => mirroredPersistStorage),
      onRehydrateStorage: () => (state) => {
        if (!state) return;
        // 旧版本在 Windows 上把整条路径当成了默认名称
        state.workspaces = state.workspaces.map((w) =>
          w.name === w.path ? { ...w, name: pathBasename(w.path) } : w
        );
      },
    }
  )
);

export function useWorkspacesSorted(): Workspace[] {
  // ⚠️ 不能在 selector 内做 sort：每次都返回新数组引用会让 zustand 无限触发重渲染
  // 用 useMemo 依赖原始 workspaces 引用，只在数组内容真正变化时重新排序
  const workspaces = useWorkspaceStore((s) => s.workspaces);
  return useMemo(
    () => [...workspaces].sort((a, b) => a.order - b.order),
    [workspaces]
  );
}
