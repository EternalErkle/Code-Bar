import { useSessionStore } from "../store/sessionStore";
import { useWorkbenchStore } from "../store/workbenchStore";

/// The open session, if it belongs to the workspace on screen.
export function selectVisibleSessionId(
  { sessions, expandedSessionId }: Pick<ReturnType<typeof useSessionStore.getState>, "sessions" | "expandedSessionId">,
  activeWorkspaceId: string | null,
): string | null {
  const session = sessions.find((item) => item.id === expandedSessionId);
  return session?.workspaceId === activeWorkspaceId ? session.id : null;
}

export function showSessionSurface(sessionId: string | null) {
  useSessionStore.getState().setActiveSession(sessionId);
  if (sessionId) {
    useSessionStore.getState().setExpandedSession(sessionId);
  }
  useWorkbenchStore.getState().showSessionSurface(sessionId);
}

export function showExplorer(sessionId: string) {
  useSessionStore.getState().setActiveSession(sessionId);
  useSessionStore.getState().setExpandedSession(sessionId);
  useWorkbenchStore.getState().showExplorer(sessionId);
}

export function showScm(sessionId: string) {
  useSessionStore.getState().setActiveSession(sessionId);
  useSessionStore.getState().setExpandedSession(sessionId);
  useWorkbenchStore.getState().showScm(sessionId);
}

export function showExplorerSearch(sessionId: string, dir = "") {
  useSessionStore.getState().setActiveSession(sessionId);
  useSessionStore.getState().setExpandedSession(sessionId);
  useWorkbenchStore.getState().showExplorerSearch(sessionId, dir);
}

export function resetWorkbenchMode() {
  useWorkbenchStore.getState().resetWorkbenchMode();
}
