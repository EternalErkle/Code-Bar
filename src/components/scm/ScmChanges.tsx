import { useState, type ReactNode } from "react";
import { Check, FileText, Minus, Plus, Trash2, Undo2 } from "lucide-react";
import { useAppI18n } from "../../i18n";
import {
  discardScm,
  isOutsideSession,
  openScmEntry,
  openScmFileInEditor,
  resolveAllScmConflicts,
  stageScm,
  unstageScm,
} from "../../services/scmCommands";
import { buildDiffTabId, useEditorStore } from "../../store/editorStore";
import { type ScmEntryGroup, type ScmGroupKey, type ScmStatusEntry, type ScmStatusGroups } from "../../store/scmStore";
import { ConfirmButton, IconButton, Section } from "./ScmUi";

const KIND_MARKS: Record<string, { mark: string; color: string }> = {
  added: { mark: "A", color: "var(--ci-green)" },
  untracked: { mark: "U", color: "var(--ci-green)" },
  modified: { mark: "M", color: "var(--ci-yellow)" },
  renamed: { mark: "R", color: "var(--ci-accent)" },
  deleted: { mark: "D", color: "var(--ci-red)" },
  conflicted: { mark: "!", color: "var(--ci-red)" },
};

/// 每组先渲染这么多行，其余按需展开
const PAGE = 200;

function useActiveTabId(sessionId: string) {
  return useEditorStore((s) => {
    const groupId = s.activeGroupIdBySessionId[sessionId];
    return groupId ? s.groupsById[groupId]?.activeTabId ?? null : null;
  });
}

export interface ScmFileItem {
  path: string;
  oldPath?: string | null;
  kind: string;
  additions?: number;
  deletions?: number;
}

export function ScmFileList<T extends ScmFileItem>({ sessionId, group, files, revision, nested, renderActions }: {
  sessionId: string;
  group: ScmEntryGroup;
  files: T[];
  revision?: string;
  nested?: boolean;
  renderActions?: (file: T) => ReactNode;
}) {
  const { t } = useAppI18n();
  const [limit, setLimit] = useState(PAGE);
  const activeTabId = useActiveTabId(sessionId);
  const pinTab = useEditorStore((s) => s.pinTab);

  return (
    <>
      {files.slice(0, limit).map((file) => {
        const split = file.path.replace(/\/$/, "").lastIndexOf("/") + 1;
        const { mark, color } = KIND_MARKS[file.kind] ?? KIND_MARKS.modified;
        const diffTabId = buildDiffTabId(sessionId, file.path, { group, revision });
        const selected = activeTabId === diffTabId || (group === "untracked" && activeTabId === `code:${sessionId}:${file.path}`);
        const classes = ["scm-row", nested && "nested", selected && "selected", file.kind === "deleted" && "gone"];
        return (
          <div key={file.path} className={classes.filter(Boolean).join(" ")}>
            <button
              type="button"
              className="scm-row-main"
              title={file.oldPath ? `${file.oldPath} → ${file.path}` : file.path}
              onClick={() => openScmEntry(sessionId, group, file, revision)}
              onDoubleClick={() => activeTabId && pinTab(activeTabId)}
            >
              <span className="scm-kind" style={{ color }} aria-label={t(`scm.kind.${file.kind}`)}>{mark}</span>
              <span className="scm-path" dir="ltr">
                <span className="scm-name">{file.path.slice(split)}</span>
                <span className="scm-folder">{file.path.slice(0, Math.max(0, split - 1))}</span>
              </span>
              {!!file.additions && <span className="scm-dim scm-add">+{file.additions}</span>}
              {!!file.deletions && <span className="scm-dim scm-del">-{file.deletions}</span>}
            </button>
            {renderActions && <span className="scm-reveal">{renderActions(file)}</span>}
          </div>
        );
      })}
      {files.length > limit && (
        <div className="scm-row">
          <button type="button" className="scm-text" onClick={() => setLimit(limit + PAGE * 5)}>
            {t("scm.showMore", { count: files.length - limit })}
          </button>
        </div>
      )}
    </>
  );
}

export function ScmChanges({ sessionId, groups, untrackedTotal, busy }: {
  sessionId: string;
  groups: ScmStatusGroups;
  untrackedTotal: number;
  busy: boolean;
}) {
  const { t } = useAppI18n();
  const { conflicts, staged, unstaged, untracked } = groups;
  if (conflicts.length + staged.length + unstaged.length + untracked.length === 0) {
    return <div className="scm-empty">{t("scm.noChanges")}</div>;
  }

  // Git cannot restore a submodule this way, and would empty a file that was never committed.
  const canDiscard = (file: ScmStatusEntry) => !file.submodule && file.kind !== "added";
  const discardable = unstaged.filter(canDiscard);
  const openButton = (file: ScmStatusEntry) => file.kind !== "deleted" && !file.submodule && !isOutsideSession(file.path) && (
    <IconButton label={t("scm.openFile")} icon={<FileText size={12} />} onClick={() => openScmFileInEditor(sessionId, file.path)} />
  );
  const stageButton = (entries: ScmStatusEntry[], label: string) => (
    <IconButton label={label} icon={<Plus size={13} />} disabled={busy} onClick={() => void stageScm(sessionId, entries)} />
  );
  const section = (group: ScmGroupKey, title: string, actions: ReactNode, renderActions: (file: ScmStatusEntry) => ReactNode, count = groups[group].length) =>
    groups[group].length > 0 && (
      <Section title={title} count={count} actions={actions}>
        <ScmFileList sessionId={sessionId} group={group} files={groups[group]} renderActions={renderActions} />
      </Section>
    );

  return (
    <>
      {section(
        "conflicts",
        t("scm.conflicts"),
        <IconButton label={t("scm.resolveAll")} icon={<Check size={13} />} disabled={busy} onClick={() => void resolveAllScmConflicts(sessionId, conflicts)} />,
        openButton,
      )}
      {section(
        "staged",
        t("scm.stagedChanges"),
        <IconButton label={t("scm.unstageAll")} icon={<Minus size={13} />} disabled={busy} onClick={() => void unstageScm(sessionId, staged)} />,
        (file) => (
          <>
            {openButton(file)}
            <IconButton label={t("scm.unstage")} icon={<Minus size={13} />} disabled={busy} onClick={() => void unstageScm(sessionId, [file])} />
          </>
        ),
      )}
      {section(
        "unstaged",
        t("scm.changes"),
        <>
          {discardable.length > 0 && (
            <ConfirmButton label={t("scm.discardAll")} confirmLabel={t("scm.discardAllConfirm", { count: discardable.length })} icon={<Undo2 size={12} />} disabled={busy} onConfirm={() => void discardScm(sessionId, discardable, false)} />
          )}
          {stageButton(unstaged, t("scm.stageAll"))}
        </>,
        (file) => (
          <>
            {openButton(file)}
            {canDiscard(file) && (
              <ConfirmButton label={t("scm.discard")} confirmLabel={t("scm.confirmDiscard")} icon={<Undo2 size={12} />} disabled={busy} onConfirm={() => void discardScm(sessionId, [file], false)} />
            )}
            {stageButton([file], t("scm.stage"))}
          </>
        ),
      )}
      {section(
        "untracked",
        t("scm.untracked"),
        <>
          <ConfirmButton label={t("scm.deleteAll")} confirmLabel={t("scm.deleteAllConfirm", { count: untracked.length })} icon={<Trash2 size={12} />} disabled={busy} onConfirm={() => void discardScm(sessionId, untracked, true)} />
          {stageButton(untracked, t("scm.stageAll"))}
        </>,
        (file) => (
          <>
            <ConfirmButton label={t("scm.delete")} confirmLabel={t("scm.confirmDelete")} icon={<Trash2 size={12} />} disabled={busy} onConfirm={() => void discardScm(sessionId, [file], true)} />
            {stageButton([file], t("scm.stage"))}
          </>
        ),
        untrackedTotal,
      )}
      {untrackedTotal > untracked.length && (
        <div className="scm-empty">{t("scm.untrackedCapped", { shown: untracked.length, total: untrackedTotal })}</div>
      )}
    </>
  );
}
