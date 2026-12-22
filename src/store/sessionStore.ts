import { create } from "zustand";
import { useExplorerStore } from "./explorerStore";
import { useScmStore } from "./scmStore";
import { createJSONStorage, persist } from "zustand/middleware";
import { getI18n } from "../i18n";
import { isSameFolder } from "../services/paths";
import { mirroredPersistStorage } from "./persistStorage";
import { useSettingsStore, type RunnerConfig } from "./settingsStore";

// ── 类型定义 ────────────────────────────────────────────────

export type SessionStatus = "idle" | "running" | "waiting" | "suspended" | "done" | "error";

/// 启动 CLI 时使用的权限模式。旧会话没有该字段，一律按 default 处理。
export const PERMISSION_MODES = ["default", "plan", "acceptEdits", "bypass"] as const;
export type PermissionMode = (typeof PERMISSION_MODES)[number];

export function resolvePermissionMode(value: unknown): PermissionMode {
  return PERMISSION_MODES.find((mode) => mode === value) ?? "default";
}

/// 等待的原因：CLI 需要用户批准或回答，或者当前回合已结束
export type WaitingReason = "permission" | "done";

export interface DiffFile {
  path: string;
  type: "added" | "modified" | "deleted" | "renamed";
  additions: number;
  deletions: number;
  binary?: boolean;
  oldPath?: string;
  hunks: DiffHunk[];
}

export interface DiffHunk {
  /// 后端给出的内容指纹；缺失表示该 hunk 未完整显示，不能对其执行操作
  id?: string;
  header: string;
  lines: DiffLine[];
}

export interface DiffLine {
  type: "context" | "added" | "deleted";
  content: string;
  oldLineNo?: number;
  newLineNo?: number;
  noNewline?: boolean;
}

/// "worktree": own worktree created by Code Bar. "existing": a worktree the user already had.
/// "shared": works directly in the repo folder.
export type SessionIsolation = "worktree" | "existing" | "shared";

export interface ClaudeSession {
  id: string;
  name: string;
  /// 用户在创建时显式命名过；首条消息的自动命名不应覆盖它
  nameIsCustom?: boolean;
  workspaceId: string;   // 归属的 Workspace ID
  workdir: string;       // 冗余存储，方便直接传给 PTY
  status: SessionStatus;
  waitingReason?: WaitingReason; // 仅在 status 为 waiting 时有意义，不持久化
  currentTask: string;
  /// What the session was opened for. Later prompts and errors only change currentTask.
  firstTask?: string;
  createdAt: number;
  diffFiles: DiffFile[];
  runner: RunnerConfig;
  permissionMode?: PermissionMode;
  pid?: number;
  branchName?: string;     // AI 在本 session 中使用的 git 分支名（如 ci/1a2b3c/session-3）
  baseBranch?: string;     // 任务开始时的基础分支（如 main/master）
  worktreePath?: string;   // git worktree 路径
  repoPath?: string;       // 所属仓库路径；缺省时为 workspace 路径
  isolation?: SessionIsolation;
  /// 只有 Code Bar 创建的 worktree / 分支才允许随 session 一起删除
  ownsWorktree?: boolean;
  ownsBranch?: boolean;
  providerSessionId?: string; // 绑定的 provider 原生会话 ID（用于 codex/claude resume）
}

export type NewSession = Pick<
  ClaudeSession,
  "id" | "workspaceId" | "workdir" | "runner" | "branchName" | "baseBranch" | "worktreePath" | "repoPath" | "isolation" | "ownsWorktree" | "ownsBranch"
> & { name?: string };

interface SessionStore {
  sessions: ClaudeSession[];
  activeSessionId: string | null;
  expandedSessionId: string | null;
  sessionOrderByWorkspace: Record<string, string[]>;

  // 工作目录已就绪的 session。worktree 在加入列表之前就已创建完成，
  // 所以列表里的每个 session 都在其中。不持久化。
  worktreeReadyIds: Set<string>;
  // 工作目录已不存在的 session。不持久化，由 SessionList 定期检查。
  missingFolderIds: string[];
  // 每次请求“重新启动并恢复”时加一。SessionPanel 以它为 key 的一部分，
  // 重新挂载后会按已绑定的对话恢复。不持久化。
  restartCounts: Record<string, number>;

  addSession: (session: NewSession) => string;
  removeSession: (id: string) => void;
  setActiveSession: (id: string | null) => void;
  updateSession: (id: string, patch: Partial<ClaudeSession>) => void;
  setExpandedSession: (id: string | null) => void;
  setMissingFolderIds: (ids: string[]) => void;
  requestRestart: (id: string) => void;
  mergeRecoveredSessions: (sessions: ClaudeSession[]) => void;
  reorderWorkspaceSessions: (workspaceId: string, orderedSessionIds: string[]) => void;
  reorderWorkspaceSessionsByVisibleMove: (workspaceId: string, activeId: string, overId: string) => void;
}

// ── 工厂函数 ─────────────────────────────────────────────────

const STATUS_PRIORITY: Partial<Record<SessionStatus, number>> = {
  waiting: 0,
  running: 1,
  suspended: 2,
};

function getStatusPriority(status: SessionStatus): number {
  return STATUS_PRIORITY[status] ?? 3;
}

function dedupeSessionIds(ids: string[]): string[] {
  const seen = new Set<string>();
  const deduped: string[] = [];

  for (const id of ids) {
    if (seen.has(id)) continue;
    seen.add(id);
    deduped.push(id);
  }

  return deduped;
}

function normalizeSessionIdentityValue(value: string | undefined): string | null {
  const normalized = value?.trim();
  return normalized ? normalized : null;
}

function isSameLogicalSession(existing: ClaudeSession, incoming: ClaudeSession): boolean {
  const existingWorktree = normalizeSessionIdentityValue(existing.worktreePath);
  const incomingWorktree = normalizeSessionIdentityValue(incoming.worktreePath);
  if (existingWorktree && incomingWorktree) {
    return existing.workspaceId === incoming.workspaceId && existingWorktree === incomingWorktree;
  }

  const existingProviderSessionId = normalizeSessionIdentityValue(existing.providerSessionId);
  const incomingProviderSessionId = normalizeSessionIdentityValue(incoming.providerSessionId);
  if (existingProviderSessionId && incomingProviderSessionId) {
    return existing.workspaceId === incoming.workspaceId
      && existing.runner.type === incoming.runner.type
      && existingProviderSessionId === incomingProviderSessionId;
  }

  const existingBranchName = normalizeSessionIdentityValue(existing.branchName);
  const incomingBranchName = normalizeSessionIdentityValue(incoming.branchName);
  if (existingBranchName && incomingBranchName) {
    // Two repositories of a project can have a branch of the same name.
    const sameRepo = !existing.repoPath || !incoming.repoPath || isSameFolder(existing.repoPath, incoming.repoPath);
    return existing.workspaceId === incoming.workspaceId && sameRepo && existingBranchName === incomingBranchName;
  }

  return existing.workspaceId === incoming.workspaceId && existing.createdAt === incoming.createdAt;
}

/// 旧版本保存的 session 没有隔离方式和归属信息，只能从路径与分支名推断。
/// 只认 Code Bar 自己的目录和分支命名；拿不准时一律视为不归它所有，避免误删。
function withIsolation(session: ClaudeSession): ClaudeSession {
  if (session.isolation) return session;

  const segments = (session.worktreePath ?? "").split(/[\\/]/).filter(Boolean);
  if (segments.length === 0) {
    return { ...session, isolation: "shared", ownsWorktree: false, ownsBranch: false };
  }
  const folder = segments[segments.length - 1];
  const ownsWorktree = segments
    .slice(0, -1)
    .some((segment) => /^\.?code-bar-worktrees(-dev)?$/i.test(segment));
  const branch = /^ci\/(?:[0-9a-f]{6}\/)?(.+)$/.exec(session.branchName ?? "")?.[1];
  const ownsBranch = ownsWorktree && (branch === folder || branch === `session-${folder}`);
  return { ...session, isolation: ownsWorktree ? "worktree" : "existing", ownsWorktree, ownsBranch };
}

function buildWorkspaceManualOrder(
  sessions: ClaudeSession[],
  workspaceId: string,
  persistedOrder: string[] | undefined
): string[] {
  const workspaceSessions = sessions.filter((s) => s.workspaceId === workspaceId);
  const workspaceIds = workspaceSessions.map((s) => s.id);
  const validSet = new Set(workspaceIds);
  const normalizedPersisted = dedupeSessionIds(
    (persistedOrder ?? []).filter((id) => validSet.has(id))
  );
  const normalizedSet = new Set(normalizedPersisted);
  const missing = workspaceIds.filter((id) => !normalizedSet.has(id));
  return [...normalizedPersisted, ...missing];
}

export function orderWorkspaceSessions(
  sessions: ClaudeSession[],
  workspaceId: string,
  sessionOrderByWorkspace: Record<string, string[]>
): ClaudeSession[] {
  const workspaceSessions = sessions.filter((s) => s.workspaceId === workspaceId);
  const manualOrder = buildWorkspaceManualOrder(
    sessions,
    workspaceId,
    sessionOrderByWorkspace[workspaceId]
  );
  const manualIndex = new Map(manualOrder.map((id, index) => [id, index]));

  return [...workspaceSessions].sort((a, b) => {
    const priorityDelta = getStatusPriority(a.status) - getStatusPriority(b.status);
    if (priorityDelta !== 0) return priorityDelta;

    const aIndex = manualIndex.get(a.id) ?? Number.MAX_SAFE_INTEGER;
    const bIndex = manualIndex.get(b.id) ?? Number.MAX_SAFE_INTEGER;
    if (aIndex !== bIndex) return aIndex - bIndex;

    return a.createdAt - b.createdAt;
  });
}

/// A submitted prompt sets the task and the running status together; an error does not.
function firstTaskAfter(session: ClaudeSession, patch: Partial<ClaudeSession>): string | undefined {
  if (session.firstTask || !patch.currentTask || patch.status !== "running") return session.firstTask;
  // Sessions saved before this field existed still have an earlier task here.
  return session.currentTask && session.status !== "error" ? session.currentTask : patch.currentTask;
}

function resolveRunnerField(current: string | undefined, fallback: string | undefined): string | undefined {
  return current && current.trim() ? current : fallback;
}

function hydrateRunnerConfig(runner: RunnerConfig): RunnerConfig {
  const resolved = useSettingsStore.getState().getRunnerConfigForType(runner.type);
  return {
    type: runner.type,
    cliPath: resolveRunnerField(runner.cliPath, resolved.cliPath),
    cliArgs: resolveRunnerField(runner.cliArgs, resolved.cliArgs),
    apiBaseUrl: resolveRunnerField(runner.apiBaseUrl, resolved.apiBaseUrl),
    apiKeyOverride: resolveRunnerField(runner.apiKeyOverride, resolved.apiKeyOverride),
  };
}

function makeSession(
  overrides: Partial<Omit<ClaudeSession, "runner">> & { id: string; workspaceId: string; workdir: string; runner: RunnerConfig }
): ClaudeSession {
  const i18n = getI18n();
  return {
    name: i18n.isInitialized
      ? i18n.t("session.defaultName", { id: overrides.id })
      : `Session ${overrides.id}`,
    status: "idle",
    currentTask: "",
    createdAt: Date.now(),
    diffFiles: [],
    ...overrides,
    // 显式传入 name 即视为用户自定义，之后自动命名不再覆盖
    nameIsCustom: overrides.nameIsCustom ?? overrides.name !== undefined,
    runner: hydrateRunnerConfig(overrides.runner),
  };
}

// ── Store ─────────────────────────────────────────────────────

export const useSessionStore = create<SessionStore>()(
  persist(
    (set) => ({
      sessions: [],
      activeSessionId: null,
      expandedSessionId: null,
      sessionOrderByWorkspace: {},
      worktreeReadyIds: new Set<string>(),
      missingFolderIds: [],
      restartCounts: {},

      addSession: ({ name, ...session }) => {
        const { workspaceId } = session;
        const s = makeSession({ ...session, ...(name ? { name } : {}) });
        set((state) => ({
          sessions: [...state.sessions, s],
          activeSessionId: s.id,
          worktreeReadyIds: new Set(state.worktreeReadyIds).add(s.id),
          sessionOrderByWorkspace: {
            ...state.sessionOrderByWorkspace,
            [workspaceId]: [...(state.sessionOrderByWorkspace[workspaceId] ?? []), s.id],
          },
        }));
        return s.id;
      },

      removeSession: (id) => {
        // 同时回收该 session 的 explorer 缓存（目录项 + 节点图），
        // 否则它们会一直留在内存里直到进程退出。
        useExplorerStore.getState().removeSessionData(id);
        useScmStore.getState().removeSessionData(id);
        set((state) => {
          const sessions = state.sessions.filter((s) => s.id !== id);
          const activeSessionId =
            state.activeSessionId === id
              ? (sessions[0]?.id ?? null)
              : state.activeSessionId;
          const expandedSessionId =
            state.expandedSessionId === id
              ? null
              : state.expandedSessionId;
          const worktreeReadyIds = new Set(state.worktreeReadyIds);
          worktreeReadyIds.delete(id);
          const sessionOrderByWorkspace = Object.fromEntries(
            Object.entries(state.sessionOrderByWorkspace).map(([workspaceId, ids]) => [
              workspaceId,
              ids.filter((sid) => sid !== id),
            ])
          );
          return {
            sessions,
            activeSessionId,
            expandedSessionId,
            worktreeReadyIds,
            sessionOrderByWorkspace,
          };
        });
      },

      setActiveSession: (id) =>
        set({ activeSessionId: id }),

      setExpandedSession: (id) =>
        set({ expandedSessionId: id }),

      updateSession: (id, patch) =>
        set((state) => ({
          sessions: state.sessions.map((s) =>
            s.id === id
              // 状态变化时旧的等待原因随之失效
              ? { ...s, ...(patch.status ? { waitingReason: undefined } : {}), ...patch, firstTask: firstTaskAfter(s, patch) }
              : s
          ),
        })),

      requestRestart: (id) =>
        set((state) => ({
          restartCounts: { ...state.restartCounts, [id]: (state.restartCounts[id] ?? 0) + 1 },
        })),

      setMissingFolderIds: (ids) =>
        set((state) => (
          ids.length === state.missingFolderIds.length && ids.every((id, i) => id === state.missingFolderIds[i])
            ? {}
            : { missingFolderIds: ids }
        )),

      mergeRecoveredSessions: (recoveredSessions) =>
        set((state) => {
          if (recoveredSessions.length === 0) return {};

          const sessions = [...state.sessions];
          const worktreeReadyIds = new Set(state.worktreeReadyIds);
          const sessionOrderByWorkspace = { ...state.sessionOrderByWorkspace };
          let added = false;
          let merged = false;
          let firstRecoveredSessionId: string | null = null;

          for (const recovered of recoveredSessions) {
            const hydratedRecovered = withIsolation({
              ...recovered,
              // Rust 的 None 会变成 null，这里统一成 undefined
              worktreePath: recovered.worktreePath ?? undefined,
              branchName: recovered.branchName ?? undefined,
              baseBranch: recovered.baseBranch ?? undefined,
              repoPath: recovered.repoPath ?? undefined,
              runner: hydrateRunnerConfig(recovered.runner),
              diffFiles: [...recovered.diffFiles],
            });
            firstRecoveredSessionId ??= hydratedRecovered.id;

            const existingIndex = sessions.findIndex((session) => session.id === hydratedRecovered.id);
            if (existingIndex >= 0) {
              const existingSession = sessions[existingIndex];
              if (!isSameLogicalSession(existingSession, hydratedRecovered)) {
                console.warn("[session-store] skip recovered session with conflicting duplicate id", {
                  sessionId: hydratedRecovered.id,
                  existingWorkspaceId: existingSession.workspaceId,
                  recoveredWorkspaceId: hydratedRecovered.workspaceId,
                  existingWorktreePath: existingSession.worktreePath,
                  recoveredWorktreePath: hydratedRecovered.worktreePath,
                  existingProviderSessionId: existingSession.providerSessionId,
                  recoveredProviderSessionId: hydratedRecovered.providerSessionId,
                });
                continue;
              }

              sessions[existingIndex] = {
                ...existingSession,
                ...hydratedRecovered,
                runner: hydrateRunnerConfig(hydratedRecovered.runner),
                diffFiles: [...hydratedRecovered.diffFiles],
              };
              merged = true;
            } else {
              sessions.push(hydratedRecovered);
              added = true;
            }

            worktreeReadyIds.add(hydratedRecovered.id);

            const workspaceId = hydratedRecovered.workspaceId;
            const nextOrder = [...(sessionOrderByWorkspace[workspaceId] ?? []), hydratedRecovered.id];
            sessionOrderByWorkspace[workspaceId] = buildWorkspaceManualOrder(
              sessions,
              workspaceId,
              nextOrder
            );
          }

          if (!added && !merged) return {};

          return {
            sessions,
            worktreeReadyIds,
            sessionOrderByWorkspace,
            activeSessionId: state.activeSessionId ?? firstRecoveredSessionId,
          };
        }),

      reorderWorkspaceSessions: (workspaceId, orderedSessionIds) =>
        set((state) => {
          const manualOrder = buildWorkspaceManualOrder(
            state.sessions,
            workspaceId,
            orderedSessionIds
          );
          return {
            sessionOrderByWorkspace: {
              ...state.sessionOrderByWorkspace,
              [workspaceId]: manualOrder,
            },
          };
        }),

      reorderWorkspaceSessionsByVisibleMove: (workspaceId, activeId, overId) =>
        set((state) => {
          const visibleOrdered = orderWorkspaceSessions(
            state.sessions,
            workspaceId,
            state.sessionOrderByWorkspace
          );
          const oldIndex = visibleOrdered.findIndex((s) => s.id === activeId);
          const newIndex = visibleOrdered.findIndex((s) => s.id === overId);
          if (oldIndex < 0 || newIndex < 0 || oldIndex === newIndex) return {};

          const activeSession = visibleOrdered[oldIndex];
          const overSession = visibleOrdered[newIndex];
          const activePriority = getStatusPriority(activeSession.status);
          const overPriority = getStatusPriority(overSession.status);
          if (activePriority !== overPriority) return {};

          const sameGroupVisible = visibleOrdered.filter(
            (session) => getStatusPriority(session.status) === activePriority
          );
          const groupOldIndex = sameGroupVisible.findIndex((s) => s.id === activeId);
          const groupNewIndex = sameGroupVisible.findIndex((s) => s.id === overId);
          if (groupOldIndex < 0 || groupNewIndex < 0 || groupOldIndex === groupNewIndex) return {};

          const movedGroup = [...sameGroupVisible];
          const [moved] = movedGroup.splice(groupOldIndex, 1);
          movedGroup.splice(groupNewIndex, 0, moved);
          const movedGroupIds = movedGroup.map((s) => s.id);
          const movedGroupIndex = new Map(movedGroupIds.map((id, index) => [id, index]));

          const manualOrder = buildWorkspaceManualOrder(
            state.sessions,
            workspaceId,
            state.sessionOrderByWorkspace[workspaceId]
          );
          const nextOrder = [...manualOrder].sort((a, b) => {
            const aIdx = movedGroupIndex.get(a);
            const bIdx = movedGroupIndex.get(b);
            if (aIdx === undefined && bIdx === undefined) return 0;
            if (aIdx === undefined) return 1;
            if (bIdx === undefined) return -1;
            return aIdx - bIdx;
          });

          if (nextOrder.every((id, index) => id === manualOrder[index])) {
            return {};
          }

          return {
            sessionOrderByWorkspace: {
              ...state.sessionOrderByWorkspace,
              [workspaceId]: nextOrder,
            },
          };
        }),
    }),
    {
      name: "code-bar-sessions",
      storage: createJSONStorage(() => mirroredPersistStorage),
      // expandedSessionId 和 worktreeReadyIds 不持久化
      partialize: (state) => ({
        sessions: state.sessions.map((s) => ({
          ...s,
          // running/waiting 状态在重启后 PTY 已不存在，重置为 idle
          status: (s.status === "running" || s.status === "waiting") ? "idle" : s.status,
          waitingReason: undefined,
          // diffFiles 不持久化（避免大 diff payload 写入 localStorage / WAL）
          diffFiles: [],
          pid: undefined,
        })),
        activeSessionId: state.activeSessionId,
        sessionOrderByWorkspace: state.sessionOrderByWorkspace,
      }),
      onRehydrateStorage: () => (state) => {
        if (!state) return;
        const sessionIdCounts = new Map<string, number>();
        for (const session of state.sessions) {
          sessionIdCounts.set(session.id, (sessionIdCounts.get(session.id) ?? 0) + 1);
        }
        const duplicateSessionIds = [...sessionIdCounts.entries()]
          .filter(([, count]) => count > 1)
          .map(([id]) => id);
        if (duplicateSessionIds.length > 0) {
          console.warn("[session-store] duplicate session ids found during rehydrate", {
            sessionIds: duplicateSessionIds,
          });
        }

        state.sessions = state.sessions.map(withIsolation);
        state.worktreeReadyIds = new Set(state.sessions.map((s) => s.id));

        // 修复每个 workspace 的 session顺序：补齐遗漏、去掉无效项
        const byWorkspace = state.sessions.reduce<Record<string, string[]>>((acc, s) => {
          acc[s.workspaceId] = [...(acc[s.workspaceId] ?? []), s.id];
          return acc;
        }, {});
        const normalizedOrder: Record<string, string[]> = {};
        for (const [workspaceId, ids] of Object.entries(byWorkspace)) {
          const validSet = new Set(ids);
          const persisted = dedupeSessionIds(
            (state.sessionOrderByWorkspace?.[workspaceId] ?? []).filter((id) => validSet.has(id))
          );
          const persistedSet = new Set(persisted);
          const missing = ids.filter((id) => !persistedSet.has(id));
          normalizedOrder[workspaceId] = [...persisted, ...missing];
        }
        state.sessionOrderByWorkspace = normalizedOrder;
      },
    }
  )
);
