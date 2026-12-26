import { invoke } from "@tauri-apps/api/core";
import { useSessionStore, type ClaudeSession } from "../store/sessionStore";
import { useSettingsStore } from "../store/settingsStore";
import { useWorkspaceStore } from "../store/workspaceStore";
import { hasNativeResumeBinding } from "./runnerCommands";
import { selectVisibleSessionId } from "./workbenchCommands";

interface IdleSession {
  sessionId: string;
  generation: number;
}

/// A suspended session has no process. Opening it resumes the same conversation, so it
/// needs a stored conversation, and an unanswered question would be lost.
export function canSuspend(session: ClaudeSession): boolean {
  return session.status === "waiting"
    && session.waitingReason !== "permission"
    && hasNativeResumeBinding(session);
}

/// Like `canSuspend`, for sessions whose process the backend reported as idle. One that was
/// only reopened keeps its old status until its first prompt, so "waiting" is not required.
function canAutoSuspend(session: ClaudeSession): boolean {
  if (session.status === "waiting") return canSuspend(session);
  return session.status !== "running" && session.status !== "suspended" && hasNativeResumeBinding(session);
}

export async function suspendSession(sessionId: string, generation?: number) {
  // Set first: the exit event of a suspended session must not mark it as done.
  useSessionStore.getState().updateSession(sessionId, { status: "suspended" });
  await invoke("stop_pty_session", { sessionId, generation })
    .catch((error) => console.warn("[suspend] stop failed", sessionId, error));
}

/// When each session was last on screen. Reading a long answer is not idling.
const lastVisibleAt = new Map<string, number>();

/// Suspends sessions that have been both idle and off screen for the configured time.
export async function suspendIdleSessions(now = Date.now()) {
  const visibleId = () =>
    selectVisibleSessionId(useSessionStore.getState(), useWorkspaceStore.getState().activeWorkspaceId);
  const shown = visibleId();
  if (shown) lastVisibleAt.set(shown, now);

  const minutes = useSettingsStore.getState().settings.autoSuspendMinutes;
  if (minutes === 0) return;

  const idle = await invoke<IdleSession[]>("list_idle_sessions", { minIdleSecs: minutes * 60 });
  await Promise.all(idle.map(({ sessionId, generation }) => {
    const session = useSessionStore.getState().sessions.find((item) => item.id === sessionId);
    if (!session || !canAutoSuspend(session) || sessionId === visibleId()) return;
    if (now - (lastVisibleAt.get(sessionId) ?? 0) < minutes * 60_000) return;
    return suspendSession(sessionId, generation);
  }));
}
