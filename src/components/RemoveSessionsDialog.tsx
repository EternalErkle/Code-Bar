import { useEffect, useId, useRef, useState, type CSSProperties } from "react";
import { createPortal } from "react-dom";
import { useAppI18n } from "../i18n";
import type { ClaudeSession } from "../store/sessionStore";
import type { Workspace } from "../store/workspaceStore";
import {
  findFolderUser,
  ownsFolder,
  preflightRemoval,
  removeSessions,
  removeWorkspaceEntry,
  toLifecycleError,
  type LifecycleError,
  type RemovalChoice,
  type RemovalFailure,
  type RemovalPreflight,
} from "../services/sessionLifecycle";
import { getDirtyEditorCount } from "../services/editorCommands";
import { LifecycleErrorText } from "./LifecycleErrorText";

const textStyle: CSSProperties = { margin: 0, fontSize: 12, lineHeight: 1.6, color: "var(--ci-text-muted)" };

const buttonStyle: CSSProperties = {
  border: "1px solid var(--ci-border)",
  background: "var(--ci-btn-ghost-bg)",
  borderRadius: 7,
  padding: "6px 12px",
  fontSize: 12,
  fontWeight: 600,
};

/// Confirms removing sessions, or a workspace with all its sessions, after showing what
/// deleting their worktrees would destroy. Keeping everything is the default.
export function RemoveSessionsDialog({
  workspace,
  sessions,
  removeWorkspace = false,
  onClose,
}: {
  workspace: Workspace;
  sessions: ClaudeSession[];
  removeWorkspace?: boolean;
  onClose: () => void;
}) {
  const { t, direction } = useAppI18n();
  const titleId = useId();
  const groupName = useId();
  const dialogRef = useRef<HTMLDivElement | null>(null);
  // The list shrinks as sessions are removed; what is left are the failed ones.
  const [remaining, setRemaining] = useState(sessions);
  const [preflight, setPreflight] = useState<RemovalPreflight[] | null>(null);
  const [preflightError, setPreflightError] = useState<LifecycleError | null>(null);
  const [failures, setFailures] = useState<RemovalFailure[]>([]);
  const [choice, setChoice] = useState<RemovalChoice>("keep");
  const [busy, setBusy] = useState(false);
  const [deleteContext, setDeleteContext] = useState(false);
  const [contextError, setContextError] = useState<LifecycleError | null>(null);

  useEffect(() => {
    let cancelled = false;
    setPreflight(null);
    setPreflightError(null);
    preflightRemoval(remaining, workspace)
      .then((result) => { if (!cancelled) setPreflight(result); })
      .catch((error) => { if (!cancelled) setPreflightError(toLifecycleError(error)); });
    return () => { cancelled = true; };
  }, [remaining, workspace]);

  useEffect(() => {
    const previous = document.activeElement;
    dialogRef.current?.focus();
    return () => { if (previous instanceof HTMLElement) previous.focus(); };
  }, []);

  const owned = remaining.filter(ownsFolder);
  const removedIds = remaining.map((session) => session.id);
  const folderUser = owned.map((session) => findFolderUser(session, removedIds)).find(Boolean);
  const unreadable = preflight?.find((entry) => entry.error);
  const canDelete = preflight !== null && !unreadable && !folderUser;
  const effectiveChoice = canDelete ? choice : "keep";
  const total = (key: keyof RemovalPreflight["work"]) =>
    (preflight ?? []).reduce((sum, entry) => sum + entry.work[key], 0);
  const unsavedCount = getDirtyEditorCount(removedIds);
  const activeCount = remaining.filter((session) => session.status === "running" || session.status === "waiting").length;

  const choices: { value: RemovalChoice; detail: string; destroysWork: boolean }[] = [
    { value: "keep", detail: t("isolation.remove.keepHint"), destroysWork: false },
    {
      value: "keepBranch",
      detail: t("isolation.remove.keepBranchHint", { files: total("dirty") + total("untracked") }),
      destroysWork: total("dirty") + total("untracked") + total("detached") > 0,
    },
    ...(owned.some((session) => session.ownsBranch) ? [{
      value: "deleteAll" as const,
      detail: t("isolation.remove.deleteAllHint", {
        files: total("dirty") + total("untracked"),
        commits: total("unpushed") + total("detached"),
      }),
      destroysWork: total("dirty") + total("untracked") + total("detached") + total("unpushed") > 0,
    }] : []),
  ];

  const confirm = async () => {
    setBusy(true);
    const failed = await removeSessions(remaining, workspace, effectiveChoice, preflight ?? []);
    if (failed.length === 0) {
      try {
        if (removeWorkspace) await removeWorkspaceEntry(workspace, deleteContext);
        onClose();
      } catch (error) {
        setRemaining([]);
        setContextError(toLifecycleError(error));
        setBusy(false);
      }
      return;
    }
    setFailures(failed);
    setChoice("keep");
    setRemaining(failed.map((failure) => failure.session));
    setBusy(false);
  };

  return createPortal(
    <div
      onPointerDown={(e) => { if (e.target === e.currentTarget && !busy) onClose(); }}
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 1000,
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        background: "rgba(0,0,0,0.4)",
        direction,
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.stopPropagation();
            if (!busy) onClose();
            return;
          }
          if (e.key !== "Tab") return;
          // A radio group is one tab stop: its checked option.
          const items = [...e.currentTarget.querySelectorAll<HTMLElement>("input:not(:disabled), button:not(:disabled)")]
            .filter((item) => !(item instanceof HTMLInputElement && item.type === "radio" && !item.checked));
          const edge = e.shiftKey ? items[0] : items[items.length - 1];
          if (items.length > 0 && (document.activeElement === edge || document.activeElement === e.currentTarget)) {
            e.preventDefault();
            (e.shiftKey ? items[items.length - 1] : items[0]).focus();
          }
        }}
        style={{
          width: "min(460px, calc(100vw - 32px))",
          maxHeight: "calc(100vh - 32px)",
          overflowY: "auto",
          boxSizing: "border-box",
          display: "flex",
          flexDirection: "column",
          gap: 12,
          padding: 18,
          borderRadius: 12,
          // Themed surfaces are translucent, so an opaque system color sits underneath.
          background: "linear-gradient(var(--ci-surface), var(--ci-surface)), Canvas",
          border: "1px solid var(--ci-border)",
          color: "var(--ci-text)",
          outline: "none",
          boxShadow: "0 18px 48px rgba(0,0,0,0.35)",
        }}
      >
        <h2 id={titleId} style={{ margin: 0, fontSize: 14, fontWeight: 700 }}>
          {removeWorkspace
            ? t("isolation.remove.workspaceTitle", { name: workspace.name })
            : t("isolation.remove.sessionTitle", { name: sessions[0]?.name ?? "" })}
        </h2>

        {removeWorkspace && (
          <p style={textStyle}>
            {t("isolation.remove.workspaceSummary", { sessions: remaining.length, worktrees: owned.length })}
          </p>
        )}
        {activeCount > 0 && (
          <p style={{ ...textStyle, color: "var(--ci-yellow-dark)" }}>
            {t("isolation.remove.activeSessions", { sessions: activeCount })}
          </p>
        )}

        {unsavedCount > 0 && (
          <p style={{ ...textStyle, color: "var(--ci-yellow-dark)" }}>
            {t("isolation.remove.unsavedEdits", { files: unsavedCount })}
          </p>
        )}

        {owned.length === 0 ? (
          <p style={textStyle}>{t("isolation.remove.nothingOwned")}</p>
        ) : (
          <>
            {preflight === null && !preflightError && <p role="status" style={textStyle}>{t("isolation.remove.checking")}</p>}
            {preflight && !unreadable && (
              <ul style={{ ...textStyle, paddingInlineStart: 18 }}>
                <li>{t("isolation.remove.dirty", { files: total("dirty") })}</li>
                <li>{t("isolation.remove.untracked", { files: total("untracked") })}</li>
                {total("ignored") > 0 && <li>{t("isolation.remove.ignored", { files: total("ignored") })}</li>}
                <li>{t("isolation.remove.unpushed", { commits: total("unpushed") })}</li>
                {total("detached") > 0 && <li>{t("isolation.remove.detached", { commits: total("detached") })}</li>}
              </ul>
            )}
            {folderUser && <p style={textStyle}>{t("isolation.remove.folderShared", { name: folderUser.name })}</p>}
            <fieldset disabled={busy} style={{ border: "none", margin: 0, padding: 0, minWidth: 0, display: "grid", gap: 8 }}>
              {choices.map((item) => {
                const enabled = item.value === "keep" || canDelete;
                return (
                  <label
                    key={item.value}
                    style={{
                      display: "flex",
                      alignItems: "baseline",
                      gap: 8,
                      fontSize: 12.5,
                      opacity: enabled ? 1 : 0.5,
                      cursor: enabled ? "pointer" : "default",
                    }}
                  >
                    <input
                      type="radio"
                      name={groupName}
                      checked={effectiveChoice === item.value}
                      disabled={!enabled}
                      onChange={() => setChoice(item.value)}
                    />
                    <span>
                      {t(`isolation.remove.${item.value}`)}
                      <span style={{ ...textStyle, display: "block", fontSize: 11, color: enabled && item.destroysWork ? "var(--ci-deleted-text)" : "var(--ci-text-dim)" }}>
                        {item.detail}
                      </span>
                    </span>
                  </label>
                );
              })}
            </fieldset>
          </>
        )}

        {removeWorkspace && (
          <label style={{ display: "flex", alignItems: "baseline", gap: 8, fontSize: 12.5, cursor: "pointer" }}>
            <input type="checkbox" checked={deleteContext} disabled={busy} onChange={(e) => setDeleteContext(e.target.checked)} />
            <span>
              {t("projects.deleteContext")}
              <span style={{ ...textStyle, display: "block", fontSize: 11, color: "var(--ci-text-dim)" }}>
                {t("projects.deleteContextHint")}
              </span>
            </span>
          </label>
        )}

        {contextError && <LifecycleErrorText error={contextError} />}
        {preflightError && <LifecycleErrorText error={preflightError} />}
        {unreadable?.error && (
          <LifecycleErrorText
            error={unreadable.error}
            subject={remaining.find((session) => session.id === unreadable.sessionId)?.name}
          />
        )}
        {failures.map((failure) => (
          <LifecycleErrorText key={failure.session.id} error={failure.error} subject={failure.session.name} />
        ))}

        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
          <button type="button" onClick={onClose} disabled={busy} style={{ ...buttonStyle, color: "var(--ci-text)", cursor: "pointer" }}>
            {t("common.cancel")}
          </button>
          <button
            type="button"
            onClick={() => { void confirm(); }}
            disabled={busy}
            style={{
              ...buttonStyle,
              color: "var(--ci-deleted-text)",
              background: "var(--ci-deleted-bg)",
              cursor: busy ? "wait" : "pointer",
            }}
          >
            {busy
              ? t("common.processing")
              : effectiveChoice === "keep"
              ? t("isolation.remove.confirmKeep")
              : t("isolation.remove.confirmDelete")}
          </button>
        </div>
      </div>
    </div>,
    document.body
  );
}
