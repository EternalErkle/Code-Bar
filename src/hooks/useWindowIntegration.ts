import { useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useShallow } from "zustand/react/shallow";
import { isWaitingStatus } from "../services/sessionActivity";
import { useSessionStore } from "../store/sessionStore";
import { useSettingsStore } from "../store/settingsStore";
import { useWorkbenchStore } from "../store/workbenchStore";

const inTauri = () => "__TAURI_INTERNALS__" in window;

/** Keeps the native window, tray and taskbar in step with the UI. */
export function useWindowIntegration() {
  const keepInTray = useSettingsStore((s) => s.settings.keepRunningInTray);
  // Encoded as strings so that useShallow only reports real changes.
  const waiting = useSessionStore(
    useShallow((s) =>
      s.sessions
        .filter((session) => isWaitingStatus(session.status))
        .map((session) => JSON.stringify({ id: session.id, name: session.name }))
    )
  );

  useEffect(() => {
    if (!inTauri()) return;
    void invoke("window_ready").catch(() => {});
    const unlisten = listen("new-session-requested", () => {
      useSettingsStore.getState().closeSettings();
      useWorkbenchStore.getState().requestNewSession();
    });
    return () => {
      void unlisten.then((stop) => stop()).catch(() => {});
    };
  }, []);

  useEffect(() => {
    if (inTauri()) void invoke("set_keep_in_tray", { enabled: keepInTray }).catch(() => {});
  }, [keepInTray]);

  useEffect(() => {
    if (!inTauri()) return;
    void invoke("set_waiting_sessions", {
      sessions: waiting.map((session) => JSON.parse(session)),
    }).catch(() => {});
  }, [waiting]);
}
