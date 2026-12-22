import { useEffect, useState } from "react";
import { ArrowDown, ArrowUp, Check, ChevronDown, GitBranch, MoreHorizontal, RefreshCw } from "lucide-react";
import { useAppI18n } from "../../i18n";
import {
  applyScmStash,
  createScmBranch,
  fetchScm,
  listScmBranches,
  listScmStashes,
  pullScm,
  pushScm,
  refreshScm,
  type ScmBranchEntry,
  type ScmStashEntry,
  stashScm,
  switchScmBranch,
  syncScm,
  toScmError,
  undoLastScmCommit,
} from "../../services/scmCommands";
import { type ScmError, type ScmRepositoryState } from "../../store/scmStore";
import { type ClaudeSession } from "../../store/sessionStore";
import { ConfirmButton, ErrorNotice, MenuItem, Popover } from "./ScmUi";

function BranchMenu({ session, onClose }: { session: ClaudeSession; onClose: () => void }) {
  const { t } = useAppI18n();
  const [branches, setBranches] = useState<ScmBranchEntry[] | null>(null);
  const [error, setError] = useState<ScmError | null>(null);
  const [query, setQuery] = useState("");

  useEffect(() => {
    let cancelled = false;
    listScmBranches(session)
      .then((list) => !cancelled && setBranches(list))
      .catch((raw) => !cancelled && setError(toScmError(raw)));
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session.id, session.workdir]);

  const name = query.trim();
  const localNames = new Set(branches?.filter((branch) => !branch.remote).map((branch) => branch.name));
  const matches = (branches ?? []).filter((branch) => {
    // 本地已有同名分支时不再列出远端那一份
    if (branch.remote && localNames.has(branch.name.slice(branch.name.indexOf("/") + 1))) return false;
    return branch.name.toLowerCase().includes(name.toLowerCase());
  });
  const create = () => {
    onClose();
    void createScmBranch(session.id, name);
  };

  return (
    <Popover onClose={onClose}>
      <input
        className="scm-input"
        dir="ltr"
        autoFocus
        value={query}
        aria-label={t("scm.findBranch")}
        placeholder={t("scm.findBranch")}
        onChange={(event) => setQuery(event.target.value)}
      />
      {error && <ErrorNotice error={error} />}
      {!branches && !error && <div className="scm-empty">{t("common.loading")}</div>}
      {name && !localNames.has(name) && branches && <MenuItem label={t("scm.createBranch", { name })} onClick={create} />}
      {matches.slice(0, 200).map((branch) => (
        <MenuItem
          key={`${branch.remote}:${branch.name}`}
          label={branch.name}
          icon={branch.current ? <Check size={12} /> : <GitBranch size={12} />}
          hint={branch.worktreePath ? t("scm.inOtherWorktree") : branch.remote ? t("scm.remoteBranch") : undefined}
          title={branch.worktreePath ?? undefined}
          disabled={branch.current || !!branch.worktreePath}
          onClick={() => {
            onClose();
            void switchScmBranch(session.id, branch);
          }}
        />
      ))}
    </Popover>
  );
}

function MoreMenu({ session, repository, hasChanges, onAmend, onClose }: {
  session: ClaudeSession;
  repository: ScmRepositoryState;
  hasChanges: boolean;
  onAmend: () => void;
  onClose: () => void;
}) {
  const { t, locale } = useAppI18n();
  const [stashes, setStashes] = useState<ScmStashEntry[]>([]);
  const [error, setError] = useState<ScmError | null>(null);

  useEffect(() => {
    let cancelled = false;
    listScmStashes(session)
      .then((list) => !cancelled && setStashes(list))
      .catch((raw) => !cancelled && setError(toScmError(raw)));
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session.id, session.workdir]);

  const run = (action: () => unknown) => () => {
    onClose();
    void action();
  };
  const hasCommit = !!repository.branch.head;

  return (
    <Popover onClose={onClose}>
      <MenuItem label={t("common.refresh")} onClick={run(() => refreshScm(session.id))} />
      <MenuItem label={t("scm.fetch")} onClick={run(() => fetchScm(session.id))} />
      <MenuItem label={t("scm.pull")} disabled={!repository.branch.upstream} onClick={run(() => pullScm(session.id))} />
      <MenuItem label={t("scm.push")} disabled={!repository.branch.name || !hasCommit} onClick={run(() => pushScm(session.id))} />
      <div className="scm-menu-rule" />
      <MenuItem label={t("scm.amendLast")} disabled={!hasCommit} onClick={run(onAmend)} />
      <MenuItem label={t("scm.undoLast")} confirmLabel={t("scm.undoLastConfirm")} disabled={!hasCommit} onClick={run(() => undoLastScmCommit(session.id))} />
      <div className="scm-menu-rule" />
      <MenuItem label={t("scm.stashAll")} disabled={!hasChanges || !hasCommit} onClick={run(() => stashScm(session.id))} />
      {error && <ErrorNotice error={error} />}
      {stashes.length > 0 && <div className="scm-menu-title">{t("scm.stashes")}</div>}
      {stashes.slice(0, 50).map((stash) => (
        <div key={stash.id} style={{ padding: "3px 8px" }}>
          <div className="scm-line">
            <span className="scm-grow" title={stash.title}>{stash.title}</span>
            <span className="scm-dim">{new Intl.DateTimeFormat(locale, { dateStyle: "short", timeStyle: "short" }).format(stash.createdAt * 1000)}</span>
          </div>
          <div className="scm-line">
            <button type="button" className="scm-text" onClick={run(() => applyScmStash(session.id, stash.id, "pop"))}>{t("scm.stashPop")}</button>
            <button type="button" className="scm-text quiet" onClick={run(() => applyScmStash(session.id, stash.id, "apply"))}>{t("scm.stashApply")}</button>
            <ConfirmButton className="scm-text quiet" label={t("scm.stashDrop")} confirmLabel={t("scm.confirmDelete")} onConfirm={run(() => applyScmStash(session.id, stash.id, "drop"))} />
          </div>
        </div>
      ))}
    </Popover>
  );
}

export function ScmHeader({ session, repository, busy, hasChanges, onAmend }: {
  session: ClaudeSession;
  repository: ScmRepositoryState;
  busy: boolean;
  hasChanges: boolean;
  onAmend: () => void;
}) {
  const { t } = useAppI18n();
  const [open, setOpen] = useState<"branch" | "more" | null>(null);
  const { branch } = repository;
  const toggle = (menu: "branch" | "more") => setOpen((current) => (current === menu ? null : menu));

  return (
    <div className="scm-block scm-header">
      <div className="scm-line">
        <GitBranch size={12} style={{ flexShrink: 0, color: "var(--ci-text-dim)" }} />
        <button
          type="button"
          className="scm-branch scm-line"
          data-scm-popover-trigger
          aria-haspopup="true"
          aria-expanded={open === "branch"}
          disabled={busy || !!repository.pendingOperation}
          title={branch.upstream ? t("scm.tracking", { upstream: branch.upstream }) : t("scm.switchBranch")}
          onClick={() => toggle("branch")}
        >
          <span className="scm-grow" style={{ flex: "0 1 auto" }}>
            {branch.name ?? t("scm.detached", { commit: branch.head?.slice(0, 7) ?? "" })}
          </span>
          <ChevronDown size={11} style={{ flexShrink: 0 }} />
        </button>
        {branch.name && branch.head && (
          <button
            type="button"
            className="scm-button"
            disabled={busy || !!repository.pendingOperation}
            title={branch.published
              ? t("scm.syncHint", { ahead: branch.ahead, behind: branch.behind })
              : t("scm.publishHint")}
            onClick={() => void (branch.published ? syncScm(session.id) : pushScm(session.id))}
          >
            {branch.published ? <RefreshCw size={11} /> : <ArrowUp size={11} />}
            {branch.published ? t("scm.sync") : t("scm.publish")}
            {branch.published && branch.behind > 0 && <span className="scm-line" style={{ gap: 1 }}><ArrowDown size={10} />{branch.behind}</span>}
            {branch.published && branch.ahead > 0 && <span className="scm-line" style={{ gap: 1 }}><ArrowUp size={10} />{branch.ahead}</span>}
          </button>
        )}
        <button
          type="button"
          className="scm-icon"
          data-scm-popover-trigger
          aria-haspopup="true"
          aria-expanded={open === "more"}
          aria-label={t("scm.moreActions")}
          title={t("scm.moreActions")}
          disabled={busy}
          onClick={() => toggle("more")}
        >
          <MoreHorizontal size={14} />
        </button>
      </div>
      {open === "branch" && <BranchMenu session={session} onClose={() => setOpen(null)} />}
      {open === "more" && <MoreMenu session={session} repository={repository} hasChanges={hasChanges} onAmend={onAmend} onClose={() => setOpen(null)} />}
    </div>
  );
}
