import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useAppI18n } from "../../i18n";
import {
  createScmPullRequest,
  loadScmCommitFiles,
  loadScmHistory,
  mergeScmIntoBase,
  type ScmPullRequest,
  toScmError,
  updateScmFromBase,
} from "../../services/scmCommands";
import { type ScmCommit, type ScmError, type ScmSessionBranch } from "../../store/scmStore";
import { type ClaudeSession, type DiffFile } from "../../store/sessionStore";
import { ScmFileList } from "./ScmChanges";
import { ConfirmButton, ErrorNotice, Section } from "./ScmUi";

const toItems = (files: DiffFile[]) => files.map((file) => ({ ...file, kind: file.type }));

function CommitRow({ session, commit }: { session: ClaudeSession; commit: ScmCommit }) {
  const { t, locale } = useAppI18n();
  const [open, setOpen] = useState(false);
  const [files, setFiles] = useState<DiffFile[] | null>(null);
  const [error, setError] = useState<ScmError | null>(null);

  const toggle = () => {
    setOpen(!open);
    if (open || files) return;
    setError(null);
    loadScmCommitFiles(session, commit.sha).then(setFiles, (raw) => setError(toScmError(raw)));
  };
  const date = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(commit.committedAt * 1000);

  return (
    <>
      <div className="scm-row">
        <button type="button" className="scm-row-main" aria-expanded={open} title={`${commit.sha.slice(0, 10)}\n${commit.author}\n${date}`} onClick={toggle}>
          {open ? <ChevronDown size={11} /> : <ChevronRight size={11} />}
          <span className="scm-grow" dir="auto">{commit.subject}</span>
          <span className="scm-dim" style={{ fontFamily: "monospace" }}>{commit.sha.slice(0, 7)}</span>
        </button>
      </div>
      {open && error && <ErrorNotice error={error} />}
      {open && !error && !files && <div className="scm-row nested scm-dim">{t("common.loading")}</div>}
      {open && files && (files.length > 0
        ? <ScmFileList sessionId={session.id} group="commit" revision={commit.sha} files={toItems(files)} nested />
        : <div className="scm-row nested scm-dim">{t("scm.noFilesInCommit")}</div>)}
    </>
  );
}

const HISTORY_PAGE = 20;

export function ScmRecentHistory({ session, head }: { session: ClaudeSession; head: string }) {
  const { t } = useAppI18n();
  const [limit, setLimit] = useState(HISTORY_PAGE);
  const [commits, setCommits] = useState<ScmCommit[]>([]);
  const [error, setError] = useState<ScmError | null>(null);

  useEffect(() => {
    let cancelled = false;
    loadScmHistory(session, 0, limit)
      .then((list) => {
        if (cancelled) return;
        setCommits(list);
        setError(null);
      })
      .catch((raw) => !cancelled && setError(toScmError(raw)));
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session.id, session.workdir, head, limit]);

  return (
    <Section title={t("scm.recentCommits")}>
      {error && <ErrorNotice error={error} />}
      {commits.map((commit) => <CommitRow key={commit.sha} session={session} commit={commit} />)}
      {commits.length === limit && limit < 200 && (
        <div className="scm-row">
          <button type="button" className="scm-text" onClick={() => setLimit(Math.min(200, limit * 2))}>{t("scm.olderCommits")}</button>
        </div>
      )}
    </Section>
  );
}

function PullRequestForm({ session, commits, busy, onDone, onCancel }: {
  session: ClaudeSession;
  commits: ScmCommit[];
  busy: boolean;
  onDone: (result: ScmPullRequest) => void;
  onCancel: () => void;
}) {
  const { t } = useAppI18n();
  const [title, setTitle] = useState(commits.length === 1 ? commits[0].subject : session.name);
  const [body, setBody] = useState(commits.length > 1 ? commits.map((commit) => `- ${commit.subject}`).reverse().join("\n") : "");
  const [base, setBase] = useState(session.baseBranch ?? "");
  const [draft, setDraft] = useState(false);

  return (
    <form
      className="scm-block"
      style={{ borderBottom: "none" }}
      onSubmit={(event) => {
        event.preventDefault();
        void createScmPullRequest(session.id, { baseBranch: base.trim(), title, body, draft })
          .then((result) => result.ok && onDone(result.value));
      }}
    >
      <input className="scm-input" dir="auto" autoFocus value={title} aria-label={t("scm.prTitle")} placeholder={t("scm.prTitle")} onChange={(event) => setTitle(event.target.value)} />
      <textarea className="scm-input" dir="auto" rows={4} value={body} aria-label={t("scm.prBody")} placeholder={t("scm.prBody")} onChange={(event) => setBody(event.target.value)} />
      <label className="scm-line">
        <span>{t("scm.prBase")}</span>
        <input className="scm-input" dir="ltr" value={base} onChange={(event) => setBase(event.target.value)} />
      </label>
      <label className="scm-line">
        <input type="checkbox" checked={draft} onChange={(event) => setDraft(event.target.checked)} />
        {t("scm.prDraft")}
      </label>
      <div className="scm-dim">{t("scm.prPublishes")}</div>
      <div className="scm-line">
        <button type="submit" className="scm-button primary" disabled={busy || !title.trim() || !base.trim()}>{t("scm.createPr")}</button>
        <button type="button" className="scm-text quiet" onClick={onCancel}>{t("common.cancel")}</button>
      </div>
    </form>
  );
}

export function ScmSessionBranchSection({ session, branch, branchName, hasChanges, busy }: {
  session: ClaudeSession;
  branch: ScmSessionBranch;
  branchName: string | null;
  hasChanges: boolean;
  busy: boolean;
}) {
  const { t } = useAppI18n();
  const [showForm, setShowForm] = useState(false);
  const [pullRequest, setPullRequest] = useState<ScmPullRequest | null>(null);
  const base = session.baseBranch ?? "";
  const { commits, files, behindBase } = branch;

  return (
    <Section title={t("scm.sessionBranch")} count={commits.length}>
      <div className="scm-block" style={{ borderBottom: "none", paddingBlock: 4 }}>
        <div className="scm-dim">
          {commits.length > 0 ? t("scm.commitsSince", { base }) : t("scm.noCommitsSince", { base })}
          {hasChanges && ` ${t("scm.uncommittedExcluded")}`}
        </div>
        <div className="scm-line" style={{ flexWrap: "wrap" }}>
          {commits.length > 0 && (
            <ConfirmButton label={t("scm.mergeIntoBase", { base })} confirmLabel={t("scm.mergeConfirm", { count: commits.length, base })} disabled={busy} onConfirm={() => void mergeScmIntoBase(session.id)} />
          )}
          {commits.length > 0 && branchName && (
            <button type="button" className="scm-button" disabled={busy} onClick={() => setShowForm(!showForm)}>{t("scm.createPr")}</button>
          )}
          {behindBase > 0 && (
            <button type="button" className="scm-button" disabled={busy} title={t("scm.updateHint", { base })} onClick={() => void updateScmFromBase(session.id)}>
              {t("scm.updateFromBase", { base, count: behindBase })}
            </button>
          )}
        </div>
      </div>
      {showForm && (
        <PullRequestForm
          session={session}
          commits={commits}
          busy={busy}
          onCancel={() => setShowForm(false)}
          onDone={(result) => {
            setShowForm(false);
            setPullRequest(result);
          }}
        />
      )}
      {pullRequest && (
        <div className="scm-block" role="status" style={{ borderBottom: "none" }}>
          <span style={{ lineHeight: 1.5 }}>{t(`scm.prOutcome.${pullRequest.outcome}`)}</span>
          <button type="button" className="scm-text scm-grow" onClick={() => void openUrl(pullRequest.url).catch(() => {})}>{pullRequest.url}</button>
          {pullRequest.detail && (
            <details>
              <summary className="scm-dim">{t("scm.showOutput")}</summary>
              <pre className="scm-output">{pullRequest.detail}</pre>
            </details>
          )}
        </div>
      )}
      {files.length > 0 && (
        <Section title={t("scm.filesSince", { base })} count={files.length} defaultOpen={false}>
          <ScmFileList sessionId={session.id} group="committed" files={toItems(files)} />
        </Section>
      )}
      {commits.map((commit) => <CommitRow key={commit.sha} session={session} commit={commit} />)}
    </Section>
  );
}
