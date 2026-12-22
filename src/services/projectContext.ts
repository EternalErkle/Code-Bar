import { invoke } from "@tauri-apps/api/core";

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

export const deleteProjectContext = (projectId: string) =>
  invoke<void>("delete_project_context", { projectId });
