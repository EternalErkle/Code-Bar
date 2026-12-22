import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useAppI18n } from "../i18n";
import { getQuitBlockers, type QuitBlockers } from "../services/quitGuards";
import { flushUiState } from "../store/persistStorage";

/** Saving must not hold up quitting if the backend stops answering. */
const FLUSH_TIMEOUT_MS = 1500;

async function quitNow() {
  await Promise.race([
    flushUiState(),
    new Promise((resolve) => setTimeout(resolve, FLUSH_TIMEOUT_MS)),
  ]);
  await invoke("finish_quit");
}

/** Answers quit requests from the window and the tray, asking first when work would be lost. */
export function QuitDialog() {
  const { t } = useAppI18n();
  const dialogRef = useRef<HTMLDialogElement>(null);
  const [blockers, setBlockers] = useState<QuitBlockers | null>(null);
  const [quitting, setQuitting] = useState(false);

  const quit = useCallback(() => {
    setQuitting(true);
    quitNow().catch(() => setQuitting(false));
  }, []);

  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    const unlisten = listen<number>("quit-requested", ({ payload: request }) => {
      void invoke("acknowledge_quit", { request });
      const found = getQuitBlockers();
      if (found.activeSessions === 0 && found.dirtyEditors === 0 && found.openTerminals === 0) {
        quit();
        return;
      }
      setBlockers(found);
      // The request may come from the tray while the window is hidden or minimized.
      void invoke("show_main_window");
    });
    return () => {
      void unlisten.then((stop) => stop()).catch(() => {});
    };
  }, [quit]);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (blockers && dialog && !dialog.open) dialog.showModal();
  }, [blockers]);

  if (!blockers) return null;

  return (
    <dialog
      ref={dialogRef}
      className="ci-dialog"
      aria-labelledby="quit-dialog-title"
      onClose={() => setBlockers(null)}
    >
      <h2 id="quit-dialog-title">{t("quit.title")}</h2>
      <ul>
        {blockers.activeSessions > 0 && (
          <li>{t("quit.activeSessions", { sessions: blockers.activeSessions })}</li>
        )}
        {blockers.dirtyEditors > 0 && (
          <li>{t("quit.dirtyEditors", { files: blockers.dirtyEditors })}</li>
        )}
        {blockers.openTerminals > 0 && (
          <li>{t("quit.openTerminals", { terminals: blockers.openTerminals })}</li>
        )}
      </ul>
      <div className="ci-dialog-actions">
        <button type="button" autoFocus disabled={quitting} onClick={() => dialogRef.current?.close()}>
          {t("common.cancel")}
        </button>
        <button type="button" className="ci-dialog-danger" disabled={quitting} onClick={quit}>
          {quitting ? t("quit.quitting") : t("quit.confirm")}
        </button>
      </div>
    </dialog>
  );
}
