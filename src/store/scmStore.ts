import { create } from "zustand";
import { type DiffFile } from "./sessionStore";

export type ScmStatusKind = "added" | "modified" | "deleted" | "renamed" | "untracked" | "conflicted";

/// 路径相对于会话目录。会话位于仓库子目录时，目录之外的文件以 "../" 开头：
/// git 操作接受它们，编辑器不能打开它们。
export interface ScmStatusEntry {
  path: string;
  kind: ScmStatusKind;
  staged: boolean;
  unstaged: boolean;
  conflicted: boolean;
  oldPath?: string | null;
  submodule?: boolean;
}

export interface ScmStatusGroups {
  conflicts: ScmStatusEntry[];
  staged: ScmStatusEntry[];
  unstaged: ScmStatusEntry[];
  untracked: ScmStatusEntry[];
}

export type ScmGroupKey = keyof ScmStatusGroups;
/// "committed" 是会话分支相对基础分支的全部提交，"commit" 是单个提交
export type ScmEntryGroup = "committed" | "commit" | ScmGroupKey;
export type ScmHunkAction = "stage" | "unstage" | "discard";

export interface ScmSnapshot {
  files: DiffFile[];
  loadedAt: number | null;
}

export interface ScmBranchState {
  /// 分离 HEAD 时为 null
  name: string | null;
  /// 首次提交之前为 null
  head: string | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  published: boolean;
}

export type ScmPendingOperation = "merge" | "rebase" | "cherryPick" | "revert";

export interface ScmRepositoryState {
  repository: boolean;
  branch: ScmBranchState;
  untrackedTotal: number;
  mergeBase: string | null;
  baseHead: string | null;
  pendingOperation: ScmPendingOperation | null;
}

export interface ScmCommit {
  sha: string;
  subject: string;
  author: string;
  committedAt: number;
}

export interface ScmSessionBranch {
  commits: ScmCommit[];
  files: DiffFile[];
  behindBase: number;
}

/// code 对应 scm.error.* 文案，detail 是工具的原始输出
export interface ScmError {
  code: string;
  detail: string;
}

export interface ScmOperation {
  id: string;
  name: string;
  cancellable: boolean;
  progress: string;
}

export interface ScmFileDiff extends DiffFile {
  truncated: boolean;
  noteCode?: "mode" | "submodule" | "renamed" | "metadata";
  noteDetail?: string;
}

export interface ScmConflictVersion {
  label: "base" | "ours" | "theirs" | "working";
  content: string;
  isBinary: boolean;
  missing: boolean;
}

export interface ScmConflictPayload {
  path: string;
  versions: ScmConflictVersion[];
}

interface ScmSessionTables {
  snapshotBySessionId: Record<string, ScmSnapshot>;
  statusBySessionId: Record<string, ScmStatusGroups>;
  repositoryBySessionId: Record<string, ScmRepositoryState>;
  sessionBranchBySessionId: Record<string, ScmSessionBranch | null>;
  commitMessageBySessionId: Record<string, string>;
  operationBySessionId: Record<string, ScmOperation | null>;
  errorBySessionId: Record<string, ScmError | null>;
  /// 刷新失败单独记录：它会在下一次成功刷新时自行消失，操作错误则等用户关闭
  refreshErrorBySessionId: Record<string, ScmError | null>;
  /// 文件监听没能启动：改动不会自动出现
  watchErrorBySessionId: Record<string, ScmError | null>;
  /// 每次刷新加一。打开着的 diff 据此重新读取内容
  revisionBySessionId: Record<string, number>;
}

interface ScmStore extends ScmSessionTables {
  setFor: <K extends keyof ScmSessionTables>(table: K, sessionId: string, value: ScmSessionTables[K][string]) => void;
  removeSessionData: (sessionId: string) => void;
}

export const EMPTY_SCM_GROUPS: ScmStatusGroups = {
  conflicts: [],
  staged: [],
  unstaged: [],
  untracked: [],
};

const EMPTY_TABLES: ScmSessionTables = {
  snapshotBySessionId: {},
  statusBySessionId: {},
  repositoryBySessionId: {},
  sessionBranchBySessionId: {},
  commitMessageBySessionId: {},
  operationBySessionId: {},
  errorBySessionId: {},
  refreshErrorBySessionId: {},
  watchErrorBySessionId: {},
  revisionBySessionId: {},
};

export const useScmStore = create<ScmStore>()((set) => ({
  ...EMPTY_TABLES,

  setFor: (table, sessionId, value) => set((state) => {
    if (state[table][sessionId] === value) return {};
    return { [table]: { ...state[table], [sessionId]: value } } as Partial<ScmStore>;
  }),

  removeSessionData: (sessionId) => set((state) => Object.fromEntries(
    (Object.keys(EMPTY_TABLES) as (keyof ScmSessionTables)[]).map((table) => {
      const { [sessionId]: _removed, ...rest } = state[table] as Record<string, unknown>;
      return [table, rest];
    }),
  ) as Partial<ScmStore>),
}));
