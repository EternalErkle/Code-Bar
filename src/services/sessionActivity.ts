import type { SessionStatus } from "../store/sessionStore";

/** Statuses with a live runner that quitting would interrupt. */
const ACTIVE_STATUSES: ReadonlySet<SessionStatus> = new Set<SessionStatus>(["running", "waiting"]);

/** Statuses where the runner is blocked until the user acts. */
const WAITING_STATUSES: ReadonlySet<SessionStatus> = new Set<SessionStatus>(["waiting"]);

export function isActiveStatus(status: SessionStatus): boolean {
  return ACTIVE_STATUSES.has(status);
}

export function isWaitingStatus(status: SessionStatus): boolean {
  return WAITING_STATUSES.has(status);
}
