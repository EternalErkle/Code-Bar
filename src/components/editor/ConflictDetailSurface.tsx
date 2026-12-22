import { useEffect, useState } from "react";
import { GitMerge } from "lucide-react";
import { useAppI18n } from "../../i18n";
import { isOutsideSession, loadScmConflict, openScmFileInEditor, resolveScmConflict, toScmError } from "../../services/scmCommands";
import { type ScmConflictPayload, type ScmError, useScmStore } from "../../store/scmStore";
import { type ClaudeSession } from "../../store/sessionStore";
import { ConfirmButton, ErrorNotice } from "../scm/ScmUi";
import { CodeEditorSurface } from "./CodeEditorSurfaceLazy";

export function ConflictDetailSurface({ session, path }: { session: ClaudeSession; path: string }) {
  const { t } = useAppI18n();
  const [payload, setPayload] = useState<ScmConflictPayload | null>(null);
  const [error, setError] = useState<ScmError | null>(null);
  const busy = useScmStore((s) => !!s.operationBySessionId[session.id]);
  const actionError = useScmStore((s) => s.errorBySessionId[session.id] ?? null);
  const revision = useScmStore((s) => s.revisionBySessionId[session.id] ?? 0);
  // 变基时 git 的 ours 指新的基底，theirs 才是用户自己的提交
  const swapped = useScmStore((s) => s.repositoryBySessionId[session.id]?.pendingOperation === "rebase");

  useEffect(() => {
    let cancelled = false;
    loadScmConflict(session, path)
      .then((next) => {
        if (cancelled) return;
        setPayload((current) => (current && JSON.stringify(current) === JSON.stringify(next) ? current : next));
        setError(null);
      })
      .catch((raw) => !cancelled && setError(toScmError(raw)));
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session.id, session.workdir, path, revision]);

  if (!payload) {
    return <div className="scm">{error ? <div className="scm-block"><ErrorNotice error={error} /></div> : <div className="scm-empty">{t("common.loading")}</div>}</div>;
  }

  const labels = {
    base: t("diff.versionBase"),
    ours: swapped ? t("diff.versionRebaseOnto") : t("diff.versionOurs"),
    theirs: swapped ? t("diff.versionRebaseCommit") : t("diff.versionTheirs"),
    working: t("diff.versionWorking"),
  };
  const isMissing = (label: "base" | "ours" | "theirs") => payload.versions.find((version) => version.label === label)?.missing !== false;
  if (isMissing("base") && isMissing("ours") && isMissing("theirs")) {
    return <div className="scm"><div className="scm-empty">{t("diff.conflictResolved", { path })}</div></div>;
  }
  const accept = (side: "ours" | "theirs") => (
    <ConfirmButton
      label={isMissing(side) ? t("diff.acceptDeletion", { version: labels[side] }) : t("diff.acceptVersion", { version: labels[side] })}
      confirmLabel={t("diff.acceptConfirm")}
      disabled={busy}
      onConfirm={() => void resolveScmConflict(session.id, path, side)}
    />
  );

  return (
    <div className="scm">
      <div className="scm-block">
        <div className="scm-line">
          <GitMerge size={12} style={{ flexShrink: 0 }} />
          <span className="scm-grow" dir="ltr" title={path}>{path}</span>
        </div>
        <div className="scm-line" style={{ flexWrap: "wrap" }}>
          {accept("ours")}
          {accept("theirs")}
          {!isOutsideSession(path) && (
            <button type="button" className="scm-button" onClick={() => openScmFileInEditor(session.id, path)}>{t("diff.editByHand")}</button>
          )}
          <button type="button" className="scm-button" disabled={busy} onClick={() => void resolveScmConflict(session.id, path, "working")}>{t("diff.markResolved")}</button>
          {actionError?.code === "conflictMarkers" && (
            <ConfirmButton label={t("diff.markResolvedAnyway")} confirmLabel={t("diff.markersConfirm")} disabled={busy} onConfirm={() => void resolveScmConflict(session.id, path, "working", true)} />
          )}
        </div>
        {error && <ErrorNotice error={error} />}
        {actionError && <ErrorNotice error={actionError} />}
      </div>

      <div style={{ flex: 1, minHeight: 0, display: "grid", gridTemplateColumns: "1fr 1fr", gridAutoRows: "minmax(160px, 1fr)", overflow: "auto", gap: 1, background: "var(--ci-toolbar-border)" }}>
        {payload.versions.map((version) => (
          <div key={version.label} style={{ minWidth: 0, minHeight: 0, display: "flex", flexDirection: "column", background: "var(--ci-code-bg)" }}>
            <div className="scm-dim" style={{ padding: "5px 10px", borderBottom: "1px solid var(--ci-toolbar-border)" }}>{labels[version.label]}</div>
            {version.missing
              ? <div className="scm-empty">{t("diff.versionMissing")}</div>
              : version.isBinary
              ? <div className="scm-empty">{t("diff.binaryPreviewUnsupported")}</div>
              : <CodeEditorSurface path={`${path}:${version.label}`} value={version.content} onChange={() => {}} readOnly />}
          </div>
        ))}
      </div>
    </div>
  );
}
