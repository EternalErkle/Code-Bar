import { create } from "zustand";
import type { ProjectError } from "../services/projectContext";
import type { ClaudeSession } from "./sessionStore";

interface AppliedContext {
  version: string;
  error: ProjectError | null;
}

/// Not persisted: both sides describe running terminals, which end with the app.
interface ProjectStore {
  /// Context version per project, as last computed by the backend.
  versions: Record<string, string>;
  /// What each session was started with.
  applied: Record<string, AppliedContext>;
  setVersion: (projectId: string, version: string) => void;
  setApplied: (projectId: string, sessionId: string, applied: AppliedContext) => void;
}

export const useProjectStore = create<ProjectStore>()((set) => ({
  versions: {},
  applied: {},
  setVersion: (projectId, version) =>
    set((state) => ({ versions: { ...state.versions, [projectId]: version } })),
  setApplied: (projectId, sessionId, applied) =>
    set((state) => ({
      applied: { ...state.applied, [sessionId]: applied },
      versions: applied.error ? state.versions : { ...state.versions, [projectId]: applied.version },
    })),
}));

export type ContextState = "current" | "stale" | "notApplied";

/// Whether a running session works with the present context of its project.
export function contextStateOf(
  session: Pick<ClaudeSession, "id" | "workspaceId" | "status">,
  { versions, applied }: Pick<ProjectStore, "versions" | "applied">,
): ContextState {
  const own = applied[session.id];
  if (!own || (session.status !== "running" && session.status !== "waiting")) return "current";
  if (own.error) return "notApplied";
  const version = versions[session.workspaceId];
  return version && version !== own.version ? "stale" : "current";
}
