import { useEditorBufferStore } from "../store/editorBufferStore";
import { useSessionStore } from "../store/sessionStore";
import { isActiveStatus } from "./sessionActivity";

/** Things the user would lose by quitting. */
export interface QuitBlockers {
  activeSessions: number;
  dirtyEditors: number;
}

type QuitGuards = { [K in keyof QuitBlockers]: () => number };

const guards: QuitGuards = {
  activeSessions: () =>
    useSessionStore.getState().sessions.filter((session) => isActiveStatus(session.status)).length,
  dirtyEditors: () =>
    Object.values(useEditorBufferStore.getState().buffersByTabId).filter((buffer) => buffer.dirty).length,
};

/** Replaces how one kind of blocker is counted. */
export function registerQuitGuard(kind: keyof QuitBlockers, count: () => number): void {
  guards[kind] = count;
}

export function getQuitBlockers(): QuitBlockers {
  return {
    activeSessions: guards.activeSessions(),
    dirtyEditors: guards.dirtyEditors(),
  };
}
