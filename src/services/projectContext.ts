import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { flushUiState } from "../store/persistStorage";
import { useProjectStore } from "../store/projectStore";
import { useSessionStore, type ClaudeSession } from "../store/sessionStore";
import type { RunnerType } from "../store/settingsStore";
import { showSessionSurface } from "./workbenchCommands";

/// `code` is translated under `projects.errors`, `detail` names the file or the OS error.
export interface ProjectError {
  code: string;
  detail: string;
}

export function toProjectError(error: unknown): ProjectError {
  if (error && typeof error === "object" && "code" in error && "detail" in error) {
    return error as ProjectError;
  }
  return { code: "io", detail: error instanceof Error ? error.message : String(error) };
}

export interface ContextFile {
  name: string;
  size: number;
  modifiedMs: number;
}

export interface ClosedSession {
  sessionId: string;
  name: string;
  runnerType: string;
  repoPath: string;
  branch: string | null;
  firstTask: string;
  lastTask: string;
  createdAt: number;
  closedAt: number;
}

export interface ProjectContext {
  folder: string;
  instructions: string;
  knowledge: ContextFile[];
  memory: ContextFile[];
  history: ClosedSession[];
  version: string;
}

export async function loadProjectContext(projectId: string): Promise<ProjectContext> {
  // The backend reads the project's settings from the saved state.
  await flushUiState();
  const context = await invoke<ProjectContext>("load_project_context", { projectId });
  useProjectStore.getState().setVersion(projectId, context.version);
  return context;
}

/// Follows which context version each session starts with. Returns the function that stops it.
export function trackAppliedContext(): () => void {
  if (!("__TAURI_INTERNALS__" in window)) return () => {};
  const unlisten = listen<{ projectId: string; sessionId: string; version: string; error: ProjectError | null }>(
    "project-context-applied",
    ({ payload }) => {
      const { projectId, sessionId, version, error } = payload;
      useProjectStore.getState().setApplied(projectId, sessionId, { version, error });
    }
  );
  return () => { void unlisten.then((stop) => stop()).catch(() => {}); };
}

/// Ends the CLI and opens the same conversation again with the present project context.
export async function restartAndResume(sessionId: string): Promise<void> {
  await flushUiState();
  await invoke("stop_pty_session", { sessionId });
  useSessionStore.getState().requestRestart(sessionId);
  // A hidden terminal does not launch.
  showSessionSurface(sessionId);
}

export function recordClosedSession(session: ClaudeSession, repoPath: string): Promise<void> {
  const entry: ClosedSession = {
    sessionId: session.id,
    name: session.name,
    runnerType: session.runner.type,
    repoPath,
    branch: session.branchName ?? null,
    firstTask: session.firstTask ?? session.currentTask,
    lastTask: session.currentTask,
    createdAt: session.createdAt,
    closedAt: Date.now(),
  };
  return invoke<void>("record_closed_session", { projectId: session.workspaceId, entry });
}

export const saveProjectInstructions = (projectId: string, text: string, base: string) =>
  invoke<void>("save_project_instructions", { projectId, text, base });

export const readProjectMemory = (projectId: string, name: string) =>
  invoke<string>("read_project_memory", { projectId, name });

export const saveProjectMemory = (projectId: string, name: string, text: string, base: string) =>
  invoke<void>("save_project_memory", { projectId, name, text, base });

export const removeProjectMemory = (projectId: string, name: string) =>
  invoke<void>("remove_project_memory", { projectId, name });

/// Opens a file picker and copies the chosen files. Returns those that were refused.
export const pickProjectKnowledge = (projectId: string, replace?: string) =>
  invoke<ProjectError[]>("pick_project_knowledge", { projectId, replace: replace ?? null });

export const removeProjectKnowledge = (projectId: string, name: string) =>
  invoke<void>("remove_project_knowledge", { projectId, name });

/// Memory Claude already keeps for the project's repositories.
export interface ClaudeMemory {
  repoPath: string;
  files: number;
}

export const findClaudeMemory = (projectId: string) =>
  invoke<ClaudeMemory[]>("find_claude_memory", { projectId });

/// Copies Claude's notes into the project and leaves the originals. Returns the number copied.
export const copyClaudeMemory = (projectId: string) =>
  invoke<number>("copy_claude_memory", { projectId });

/// Holds names only. Commands and environment values stay in the backend.
export interface McpServer {
  id: string;
  name: string;
  runner: RunnerType;
  sources: ("user" | "local" | "repo" | "plugin" | "connector")[];
  controllable: boolean;
}

export const listMcpServers = (projectId: string) =>
  invoke<McpServer[]>("list_mcp_servers", { projectId });

export const deleteProjectContext = (projectId: string) =>
  invoke<void>("delete_project_context", { projectId });
