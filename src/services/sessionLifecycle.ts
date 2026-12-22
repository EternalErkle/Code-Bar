import { invoke } from "@tauri-apps/api/core";
import { isSameFolder } from "./paths";
import { deleteProjectContext, recordClosedSession } from "./projectContext";
import { sanitizeRunnerConfig, useSettingsStore } from "../store/settingsStore";
import { useSessionStore, type ClaudeSession } from "../store/sessionStore";
import { useWidgetTerminalStore } from "../store/widgetTerminalStore";
import { useWorkbenchStore } from "../store/workbenchStore";
import { projectRepos, useWorkspaceStore, type Workspace } from "../store/workspaceStore";

const inTauri = () => "__TAURI_INTERNALS__" in window;

// ── Errors ───────────────────────────────────────────────────

/// `code` is translated under `isolation.errors`, `detail` is raw git or OS output.
export interface LifecycleError {
  code: string;
  detail: string;
}

export function toLifecycleError(error: unknown, code = "internal"): LifecycleError {
  if (error && typeof error === "object" && "code" in error && "detail" in error) {
    return error as LifecycleError;
  }
  return { code, detail: error instanceof Error ? error.message : String(error) };
}

const warn = (step: string) => (error: unknown) => {
  console.warn(`[session-lifecycle] ${step} failed:`, error);
};

// ── Repository options ───────────────────────────────────────

export interface RepoOptions {
  isGit: boolean;
  hasCommits: boolean;
  currentBranch: string | null;
  branches: { name: string; remote: boolean; checkedOutAt: string | null }[];
  worktrees: { path: string; branch: string | null }[];
}

export async function loadRepoOptions(repoPath: string): Promise<RepoOptions> {
  if (!inTauri()) {
    return { isGit: false, hasCommits: false, currentBranch: null, branches: [], worktrees: [] };
  }
  return invoke<RepoOptions>("list_repo_options", { repoPath });
}

/// One entry per repository, as the backend expects its list of workspaces.
export function repoInputs(workspaces: Workspace[]) {
  return workspaces.flatMap((workspace) =>
    projectRepos(workspace).map((workspacePath) => ({ workspaceId: workspace.id, workspacePath }))
  );
}

/// Let Claude work in the folder and forget that it was ever removed from this project.
export async function registerRepo(workspaceId: string, path: string): Promise<void> {
  await invoke("clear_deleted_items", {
    sessionIds: [],
    workspaceIds: [],
    sessionRefs: [],
    workspaceRefs: [{ workspaceId, path }],
  }).catch(warn("clearing the deletion record"));
  await invoke("trust_workspace", { path }).catch(warn("trusting the folder"));
}

// ── Creation ─────────────────────────────────────────────────

export type IsolationChoice =
  | { isolation: "worktree"; baseBranch?: string; existingBranch?: string }
  | { isolation: "existing"; existingWorktree: string; baseBranch?: string }
  | { isolation: "shared" };

interface CreatedIsolation {
  worktreePath: string;
  branch: string | null;
  baseBranch: string | null;
  ownsWorktree: boolean;
  ownsBranch: boolean;
  locationFallback: boolean;
}

async function reserveSessionId(): Promise<string> {
  const existingSessionIds = useSessionStore.getState().sessions.map((session) => session.id);
  if (inTauri()) {
    return invoke<string>("reserve_session_id", {
      workspaces: repoInputs(useWorkspaceStore.getState().workspaces),
      existingSessionIds,
    });
  }
  return String(Math.max(0, ...existingSessionIds.map(Number).filter(Number.isFinite)) + 1);
}

/// The backend's copy of what identifies a session, used to rebuild it if the UI state is lost.
export function toRecoveryBinding(session: ClaudeSession) {
  return {
    sessionId: session.id,
    runnerType: session.runner.type,
    providerSessionId: session.providerSessionId ?? "",
    worktreePath: session.worktreePath ?? null,
    workspaceId: session.workspaceId,
    repoPath: session.repoPath ?? null,
    workdir: session.workdir,
    baseBranch: session.baseBranch ?? null,
    name: session.name,
    nameIsCustom: session.nameIsCustom ?? false,
    isolation: session.isolation ?? null,
    ownsWorktree: session.ownsWorktree ?? null,
    ownsBranch: session.ownsBranch ?? null,
  };
}

/// Create a session and open it. The folder is prepared first: if that fails nothing is added
/// and the LifecycleError is thrown, so a session never starts in a folder nobody chose.
export async function createSession({
  workspace,
  name,
  choice,
  repoPath = workspace.path,
}: {
  workspace: Workspace;
  name: string;
  choice: IsolationChoice;
  repoPath?: string;
}): Promise<{ id: string; fallbackPath: string | null }> {
  let id: string;
  let created: CreatedIsolation | null = null;
  try {
    id = await reserveSessionId();
    if (choice.isolation !== "shared") {
      const { isolation: _, ...source } = choice;
      created = await invoke<CreatedIsolation>("setup_session_worktree", {
        input: {
          repoPath,
          sessionId: id,
          name,
          worktreeLocation: useSettingsStore.getState().settings.worktreeLocation,
          ...source,
        },
      });
    }
  } catch (error) {
    throw toLifecycleError(error);
  }

  const workdir = created?.worktreePath ?? repoPath;
  if (inTauri()) {
    await invoke("clear_deleted_items", {
      sessionIds: [id],
      workspaceIds: [],
      sessionRefs: [{ sessionId: id, workspaceId: workspace.id }],
      workspaceRefs: [],
    }).catch(warn("clearing the deletion record"));
    await invoke("remember_session_workdir", { sessionId: id, workdir })
      .catch(warn("remembering the folder"));
  }

  const store = useSessionStore.getState();
  store.addSession({
    id,
    workspaceId: workspace.id,
    workdir,
    repoPath,
    name: name || undefined,
    runner: sanitizeRunnerConfig(useSettingsStore.getState().settings.runner),
    isolation: choice.isolation,
    worktreePath: created?.worktreePath,
    branchName: created?.branch ?? undefined,
    baseBranch: created?.baseBranch ?? undefined,
    ownsWorktree: created?.ownsWorktree ?? false,
    ownsBranch: created?.ownsBranch ?? false,
  });
  store.setActiveSession(id);
  store.setExpandedSession(id);
  useWorkbenchStore.getState().focusSession(id);

  const session = useSessionStore.getState().sessions.find((item) => item.id === id);
  if (inTauri() && session) {
    void invoke("save_recovery_binding", { input: toRecoveryBinding(session) })
      .catch(warn("saving the recovery record"));
  }
  return { id, fallbackPath: created?.locationFallback ? workdir : null };
}

// ── Removal ──────────────────────────────────────────────────

export type RemovalChoice = "keep" | "keepBranch" | "deleteAll";

export interface UnsavedWork {
  dirty: number;
  untracked: number;
  ignored: number;
  unpushed: number;
  detached: number;
}

export interface RemovalPreflight {
  sessionId: string;
  folderMissing: boolean;
  work: UnsavedWork;
  error: LifecycleError | null;
}

/// Sessions that work in this repository of the project.
export function sessionsInRepo(sessions: ClaudeSession[], workspace: Workspace, repo: string): ClaudeSession[] {
  return sessions.filter((session) =>
    session.workspaceId === workspace.id && isSameFolder(session.repoPath ?? workspace.path, repo)
  );
}

/// Take a repository out of the project. Refused while sessions work in it.
export function removeProjectRepo(workspaceId: string, repo: string): boolean {
  const { workspaces, removeRepo } = useWorkspaceStore.getState();
  const workspace = workspaces.find((item) => item.id === workspaceId);
  if (!workspace || sessionsInRepo(useSessionStore.getState().sessions, workspace, repo).length > 0) return false;
  removeRepo(workspaceId, repo);
  return true;
}

export function ownsFolder(session: ClaudeSession): boolean {
  return session.ownsWorktree === true && !!session.worktreePath;
}

function toRemovalTarget(session: ClaudeSession, workspace: Workspace) {
  return {
    sessionId: session.id,
    repoPath: session.repoPath ?? workspace.path,
    worktreePath: session.worktreePath ?? "",
    branch: session.ownsBranch ? session.branchName ?? null : null,
    baseBranch: session.baseBranch ?? null,
  };
}

export async function preflightRemoval(sessions: ClaudeSession[], workspace: Workspace): Promise<RemovalPreflight[]> {
  const targets = sessions.filter(ownsFolder).map((session) => toRemovalTarget(session, workspace));
  if (!inTauri() || targets.length === 0) return [];
  return invoke<RemovalPreflight[]>("preflight_session_removal", { targets });
}

/// Another session working in this session's worktree, outside the group being removed.
export function findFolderUser(session: ClaudeSession, removedIds: string[]): ClaudeSession | undefined {
  return useSessionStore.getState().sessions.find((other) =>
    other.id !== session.id && !removedIds.includes(other.id) && isSameFolder(other.workdir, session.workdir)
  );
}

/// Ends the CLI and the side-panel shells, which all keep the session folder in use.
async function stopProcesses(session: ClaudeSession): Promise<void> {
  const shells = useWidgetTerminalStore.getState().bySessionId[session.id]?.terminals ?? [];
  await Promise.all([session.id, ...shells.map((shell) => shell.id)]
    .map((sessionId) => invoke("stop_pty_session", { sessionId })));
}

async function removeOne(
  session: ClaudeSession,
  workspace: Workspace,
  choice: RemovalChoice,
  acknowledged: UnsavedWork | undefined,
): Promise<void> {
  const deletesFolder = choice !== "keep" && ownsFolder(session);
  if (inTauri()) {
    // Everything running there must be gone before the folder is touched.
    await stopProcesses(session).catch((error) => {
      if (deletesFolder) throw toLifecycleError(error, "stopFailed");
      warn("stopping the terminal")(error);
    });
    if (deletesFolder) {
      const wasWatched = await invoke<boolean>("stop_git_watch", { sessionId: session.id })
        .catch(warn("stopping the watcher"));
      await invoke("teardown_session_worktree", {
        input: {
          ...toRemovalTarget(session, workspace),
          deleteBranch: choice === "deleteAll" && session.ownsBranch === true,
          acknowledged: acknowledged ?? { dirty: 0, untracked: 0, ignored: 0, unpushed: 0, detached: 0 },
        },
      }).catch((error) => {
        // The session stays, and so must its live refresh.
        if (wasWatched) {
          void invoke("start_git_watch", { sessionId: session.id, workdir: session.workdir })
            .catch(warn("restarting the watcher"));
        }
        throw error;
      });
    }
    await recordClosedSession(session, session.repoPath ?? workspace.path).catch(warn("saving the history entry"));
    await invoke("mark_deleted_items", {
      sessionIds: [session.id],
      workspaceIds: [],
      sessionRefs: [{ sessionId: session.id, workspaceId: session.workspaceId }],
      workspaceRefs: [],
    }).catch(warn("recording the deletion"));
    await invoke("remove_session_workdir", { sessionId: session.id }).catch(warn("forgetting the folder"));
  }

  const heir = ownsFolder(session) && !deletesFolder ? findFolderUser(session, []) : undefined;
  if (heir) {
    // Someone still works there, so the right to clean it up passes on.
    useSessionStore.getState().updateSession(heir.id, {
      isolation: "worktree",
      ownsWorktree: true,
      ownsBranch: session.ownsBranch && heir.branchName === session.branchName,
    });
  }
  useSessionStore.getState().removeSession(session.id);
}

export interface RemovalFailure {
  session: ClaudeSession;
  error: LifecycleError;
}

/// Remove sessions one by one. A session whose folder could not be removed stays in the list.
export async function removeSessions(
  sessions: ClaudeSession[],
  workspace: Workspace,
  choice: RemovalChoice,
  preflight: RemovalPreflight[],
): Promise<RemovalFailure[]> {
  const failures: RemovalFailure[] = [];
  // Two sessions of the group can share a folder. A failed stop is reported by removeOne.
  if (choice !== "keep" && inTauri()) await Promise.allSettled(sessions.map(stopProcesses));
  for (const session of sessions) {
    const acknowledged = preflight.find((entry) => entry.sessionId === session.id)?.work;
    try {
      await removeOne(session, workspace, choice, acknowledged);
    } catch (error) {
      failures.push({ session, error: toLifecycleError(error) });
    }
  }
  return failures;
}

export async function removeWorkspaceEntry(workspace: Workspace, deleteContext: boolean): Promise<void> {
  if (inTauri()) {
    // First, so the project is still there to try again if its files cannot be deleted.
    if (deleteContext) await deleteProjectContext(workspace.id);
    await invoke("mark_deleted_items", {
      sessionIds: [],
      workspaceIds: [],
      sessionRefs: [],
      workspaceRefs: projectRepos(workspace).map((path) => ({ workspaceId: workspace.id, path })),
    }).catch(warn("recording the workspace deletion"));
  }
  useWorkspaceStore.getState().removeWorkspace(workspace.id);
  if (useWorkspaceStore.getState().workspaces.length === 0) {
    useWorkbenchStore.getState().resetWorkbenchMode();
  }
}

// ── Missing folders ──────────────────────────────────────────

export async function refreshMissingFolders(): Promise<void> {
  if (!inTauri()) return;
  const { sessions, setMissingFolderIds } = useSessionStore.getState();
  const paths = [...new Set(sessions.map((session) => session.workdir))];
  try {
    const missing = new Set(await invoke<string[]>("find_missing_folders", { paths }));
    setMissingFolderIds(sessions.filter((session) => missing.has(session.workdir)).map((session) => session.id));
  } catch (error) {
    warn("checking session folders")(error);
  }
}
