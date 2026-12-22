import { useSessionStore } from "../store/sessionStore";
import { useWidgetTerminalStore } from "../store/widgetTerminalStore";
import { getDirtyEditorCount } from "./editorCommands";
import { isActiveStatus } from "./sessionActivity";

/** Things the user would lose by quitting. */
export interface QuitBlockers {
  activeSessions: number;
  dirtyEditors: number;
  /** Side-panel shells, which may run a build or a dev server. */
  openTerminals: number;
}

export function getQuitBlockers(): QuitBlockers {
  return {
    activeSessions: useSessionStore.getState().sessions.filter((session) => isActiveStatus(session.status)).length,
    dirtyEditors: getDirtyEditorCount(),
    openTerminals: Object.values(useWidgetTerminalStore.getState().bySessionId)
      .reduce((count, { terminals }) => count + terminals.length, 0),
  };
}
