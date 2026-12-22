import { Sparkles } from "lucide-react";
import { useAppI18n } from "../../i18n";
import { commitScm, generateScmMessage } from "../../services/scmCommands";
import { getRunnerBadge } from "../../services/runnerCommands";
import { type ScmStatusGroups, useScmStore } from "../../store/scmStore";
import { type ClaudeSession } from "../../store/sessionStore";
import { IconButton } from "./ScmUi";

export function ScmCommitBox({ session, groups, busy, amend, onAmendChange }: {
  session: ClaudeSession;
  groups: ScmStatusGroups;
  busy: boolean;
  amend: boolean;
  onAmendChange: (amend: boolean) => void;
}) {
  const { t, isRtl } = useAppI18n();
  const message = useScmStore((s) => s.commitMessageBySessionId[session.id] ?? "");
  const setFor = useScmStore((s) => s.setFor);
  const hasStaged = groups.staged.length > 0;
  const hasChanges = hasStaged || groups.unstaged.length > 0 || groups.untracked.length > 0;
  const all = !hasStaged && !amend;
  const blocked = groups.conflicts.length > 0
    ? t("scm.resolveFirst")
    : amend
    ? (!message.trim() && !hasStaged ? t("scm.amendNeedsInput") : null)
    : !hasChanges
    ? t("scm.nothingToCommit")
    : !message.trim()
    ? t("scm.messageNeeded")
    : null;

  const submit = async () => {
    if (busy || blocked) return;
    const result = await commitScm(session.id, { all, amend });
    if (result.ok) onAmendChange(false);
  };

  return (
    <div className="scm-block">
      {amend && (
        <div className="scm-line">
          <span style={{ flex: 1, lineHeight: 1.5 }}>{t("scm.amendNote")}</span>
          <button type="button" className="scm-text quiet" onClick={() => onAmendChange(false)}>{t("common.cancel")}</button>
        </div>
      )}
      <textarea
        className="scm-input"
        dir={message ? "auto" : isRtl ? "rtl" : "ltr"}
        rows={3}
        value={message}
        aria-label={t("scm.commitMessage")}
        placeholder={t("scm.commitMessage")}
        onChange={(event) => setFor("commitMessageBySessionId", session.id, event.target.value)}
        onKeyDown={(event) => {
          if (event.key !== "Enter" || !(event.ctrlKey || event.metaKey) || event.nativeEvent.isComposing) return;
          event.preventDefault();
          void submit();
        }}
      />
      <div className="scm-line">
        <button type="button" className="scm-button primary" disabled={busy || !!blocked} title={blocked ?? "Ctrl+Enter"} onClick={() => void submit()}>
          {amend ? t("scm.amend") : all ? t("scm.commitAll") : t("scm.commitStaged", { count: groups.staged.length })}
        </button>
        <IconButton
          label={t("scm.generateMessage", { runner: getRunnerBadge(session.runner.type) })}
          icon={<Sparkles size={13} />}
          disabled={busy || !hasChanges || message.trim().length > 0}
          onClick={() => void generateScmMessage(session.id)}
        />
      </div>
    </div>
  );
}
