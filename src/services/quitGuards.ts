import { useSessionStore } from "../store/sessionStore";
import { getDirtyEditorCount } from "./editorCommands";
import { isActiveStatus } from "./sessionActivity";

/** Things the user would lose by quitting. */
export interface QuitBlockers {
  activeSessions: number;
  dirtyEditors: number;
}

export function getQuitBlockers(): QuitBlockers {
  return {
    activeSessions: useSessionStore.getState().sessions.filter((session) => isActiveStatus(session.status)).length,
    dirtyEditors: getDirtyEditorCount(),
  };
}
