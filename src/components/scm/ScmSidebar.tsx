import { useEffect, useState } from "react";
import { LoaderCircle } from "lucide-react";
import { useAppI18n } from "../../i18n";
import {
  abortScmOperation,
  cancelScmOperation,
  continueScmOperation,
  dismissScmError,
  refreshScm,
} from "../../services/scmCommands";
import { EMPTY_SCM_GROUPS, useScmStore } from "../../store/scmStore";
import { type ClaudeSession } from "../../store/sessionStore";
import { ScmChanges } from "./ScmChanges";
import { ScmCommitBox } from "./ScmCommitBox";
import { ScmHeader } from "./ScmHeader";
import { ScmRecentHistory, ScmSessionBranchSection } from "./ScmHistory";
import { ConfirmButton, ErrorNotice } from "./ScmUi";

export function ScmSidebar({ session }: { session: ClaudeSession | null }) {
  const { t } = useAppI18n();
  // key 让输入到一半的表单和展开状态不会串到另一个会话
  return session
    ? <SessionScm key={session.id} session={session} />
    : <div className="scm"><div className="scm-empty">{t("scm.noSession")}</div></div>;
}

function SessionScm({ session }: { session: ClaudeSession }) {
  const { t } = useAppI18n();
  const id = session.id;
  const groups = useScmStore((s) => s.statusBySessionId[id] ?? EMPTY_SCM_GROUPS);
  const repository = useScmStore((s) => s.repositoryBySessionId[id] ?? null);
  const sessionBranch = useScmStore((s) => s.sessionBranchBySessionId[id] ?? null);
  const operation = useScmStore((s) => s.operationBySessionId[id] ?? null);
  const error = useScmStore((s) => s.errorBySessionId[id] ?? null);
  const refreshError = useScmStore((s) => s.refreshErrorBySessionId[id] ?? null);
  const watchError = useScmStore((s) => s.watchErrorBySessionId[id] ?? null);
  const [amend, setAmend] = useState(false);
  const busy = operation !== null;

  useEffect(() => {
    void refreshScm(id);
  }, [id, session.workdir]);

  const retry = <button type="button" className="scm-text" onClick={() => void refreshScm(id)}>{t("common.refresh")}</button>;
  if (!repository) {
    return (
      <div className="scm">
        {refreshError
          ? <div className="scm-block"><ErrorNotice error={refreshError} actions={retry} /></div>
          : <div className="scm-empty">{t("common.loading")}</div>}
      </div>
    );
  }
  if (!repository.repository) {
    return <div className="scm"><div className="scm-empty">{t("scm.notRepository")}</div>{retry}</div>;
  }

  const hasChanges = groups.staged.length + groups.unstaged.length + groups.untracked.length + groups.conflicts.length > 0;
  const pending = repository.pendingOperation;

  return (
    <div className="scm">
      <ScmHeader session={session} repository={repository} busy={busy} hasChanges={hasChanges} onAmend={() => setAmend(true)} />

      {(operation || error || refreshError || watchError) && (
        <div className="scm-block">
          {operation && (
            <div role="status">
              <div className="scm-line">
                <LoaderCircle size={12} className="scm-spin" />
                <span className="scm-grow">{t(`scm.running.${operation.name}`)}</span>
                {operation.cancellable && (
                  <button type="button" className="scm-text quiet" onClick={() => cancelScmOperation(id)}>{t("common.cancel")}</button>
                )}
              </div>
              {operation.progress && <div className="scm-dim scm-grow" dir="ltr">{operation.progress}</div>}
            </div>
          )}
          {error && <ErrorNotice error={error} onDismiss={() => dismissScmError(id)} />}
          {refreshError && <ErrorNotice error={refreshError} actions={retry} />}
          {watchError && <ErrorNotice error={{ code: "watchFailed", detail: watchError.detail }} actions={retry} />}
        </div>
      )}

      {pending && (
        <div className="scm-block">
          <span style={{ lineHeight: 1.5 }}>
            {t(`scm.pending.${pending}`)} {groups.conflicts.length > 0 ? t("scm.resolveFirst") : t("scm.readyToContinue")}
          </span>
          <div className="scm-line">
            <button type="button" className="scm-button primary" disabled={busy || groups.conflicts.length > 0} onClick={() => void continueScmOperation(id)}>
              {t("scm.continue")}
            </button>
            <ConfirmButton label={t("scm.abort")} confirmLabel={t("scm.abortConfirm")} disabled={busy} onConfirm={() => void abortScmOperation(id)} />
          </div>
        </div>
      )}

      {!pending && <ScmCommitBox session={session} groups={groups} busy={busy} amend={amend} onAmendChange={setAmend} />}

      <div className="scm-list">
        <ScmChanges sessionId={id} groups={groups} untrackedTotal={repository.untrackedTotal} busy={busy} />
        {sessionBranch
          ? <ScmSessionBranchSection session={session} branch={sessionBranch} branchName={repository.branch.name} hasChanges={hasChanges} busy={busy || !!pending} />
          : repository.branch.head && <ScmRecentHistory session={session} head={repository.branch.head} />}
      </div>
    </div>
  );
}
