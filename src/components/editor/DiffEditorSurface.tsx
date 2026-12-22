import { useEffect, useState } from "react";
import { FileText, GitCommitHorizontal, Minus, Plus, Undo2 } from "lucide-react";
import { useAppI18n } from "../../i18n";
import { applyScmHunk, isOutsideSession, loadScmDiff, openScmFileInEditor, toScmError } from "../../services/scmCommands";
import { type EditorTabScm } from "../../store/editorStore";
import { type ScmError, type ScmFileDiff, useScmStore } from "../../store/scmStore";
import { type ClaudeSession } from "../../store/sessionStore";
import { DiffViewer } from "../DiffViewer";
import { ConfirmButton, ErrorNotice, IconButton } from "../scm/ScmUi";

export function DiffEditorSurface({ session, path, scm }: { session: ClaudeSession; path: string; scm: EditorTabScm }) {
  const { t } = useAppI18n();
  const [diff, setDiff] = useState<ScmFileDiff | null>(null);
  const [error, setError] = useState<ScmError | null>(null);
  const busy = useScmStore((s) => !!s.operationBySessionId[session.id]);
  const actionError = useScmStore((s) => s.errorBySessionId[session.id] ?? null);
  // 单个提交不会变，不必跟着每次刷新重新读取
  const revision = useScmStore((s) => (scm.group === "commit" ? 0 : s.revisionBySessionId[session.id] ?? 0));

  useEffect(() => {
    let cancelled = false;
    loadScmDiff(session, path, scm)
      .then((next) => {
        if (cancelled) return;
        // 内容没变就保留原对象，避免重渲染全部行
        setDiff((current) => (current && JSON.stringify(current) === JSON.stringify(next) ? current : next));
        setError(null);
      })
      .catch((raw) => {
        if (cancelled) return;
        setDiff(null);
        setError(toScmError(raw));
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session.id, session.workdir, session.baseBranch, path, scm.group, scm.revision, scm.oldPath, revision]);

  const oldPath = scm.oldPath ?? null;
  const renderHunkActions = scm.group === "unstaged"
    ? (hunkId: string) => (
      <>
        <IconButton label={t("scm.stageHunk")} icon={<Plus size={12} />} disabled={busy} onClick={() => void applyScmHunk(session.id, path, oldPath, hunkId, "stage")} />
        <ConfirmButton label={t("scm.discardHunk")} confirmLabel={t("scm.confirmDiscard")} icon={<Undo2 size={12} />} disabled={busy} onConfirm={() => void applyScmHunk(session.id, path, oldPath, hunkId, "discard")} />
      </>
    )
    : scm.group === "staged"
    ? (hunkId: string) => (
      <IconButton label={t("scm.unstageHunk")} icon={<Minus size={12} />} disabled={busy} onClick={() => void applyScmHunk(session.id, path, oldPath, hunkId, "unstage")} />
    )
    : undefined;

  const message = !diff
    ? (error ? null : t("common.loading"))
    : diff.binary
    ? t("diff.binaryPreviewUnsupported")
    : diff.hunks.length > 0
    ? null
    : diff.noteCode
    ? t(`diff.note.${diff.noteCode}`, { detail: diff.noteDetail ?? "" })
    : t("diff.noDiff");

  return (
    <div className="scm">
      <div className="scm-block">
        <div className="scm-line">
          <GitCommitHorizontal size={12} style={{ flexShrink: 0 }} />
          <span className="scm-dim" style={{ flexShrink: 0 }}>
            {t(`diff.group.${scm.group}`, { revision: scm.revision?.slice(0, 7) ?? "", base: session.baseBranch ?? "" })}
          </span>
          <span className="scm-grow" dir="ltr" title={path}>{oldPath && oldPath !== path ? `${oldPath} → ${path}` : path}</span>
          {diff && diff.additions > 0 && <span className="scm-add">+{diff.additions}</span>}
          {diff && diff.deletions > 0 && <span className="scm-del">-{diff.deletions}</span>}
          {diff && diff.type !== "deleted" && !isOutsideSession(path) && (
            <IconButton label={t("scm.openFile")} icon={<FileText size={12} />} onClick={() => openScmFileInEditor(session.id, path)} />
          )}
        </div>
        {diff?.truncated && <div className="scm-dim">{t("diff.truncated")}</div>}
        {error && <ErrorNotice error={error} />}
        {actionError && <ErrorNotice error={actionError} />}
      </div>
      {message
        ? <div className="scm-empty">{message}</div>
        : diff && <div style={{ flex: 1, minHeight: 0, containerType: "inline-size" }}><DiffViewer hunks={diff.hunks} renderHunkActions={renderHunkActions} /></div>}
    </div>
  );
}
