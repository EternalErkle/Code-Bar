import { invoke } from "@tauri-apps/api/core";
import { flushUiState } from "../store/persistStorage";
import { useWorkspaceStore, type Workspace } from "../store/workspaceStore";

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
}

export const loadProjectContext = (projectId: string) =>
  invoke<ProjectContext>("load_project_context", { projectId });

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

/// The backend reads project settings from the saved state, so a change is written out at once.
export async function updateProjectSettings(projectId: string, patch: Partial<Pick<Workspace, "projectMemory">>) {
  useWorkspaceStore.getState().updateWorkspace(projectId, patch);
  await flushUiState();
}

export const deleteProjectContext = (projectId: string) =>
  invoke<void>("delete_project_context", { projectId });
