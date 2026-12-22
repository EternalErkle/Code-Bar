import { motion } from "framer-motion";
import { useEffect, useId, useMemo, useState, type CSSProperties, type ReactNode } from "react";
import { useAppI18n } from "../i18n";
import { useSettingsStore, isGlassTheme } from "../store/settingsStore";
import { useSessionStore, type SessionIsolation } from "../store/sessionStore";
import { pathBasename, projectRepos, useWorkspaceStore, type Workspace } from "../store/workspaceStore";
import {
  createSession,
  loadRepoOptions,
  toLifecycleError,
  type IsolationChoice,
  type LifecycleError,
  type RepoOptions,
} from "../services/sessionLifecycle";
import { isSameFolder } from "../services/paths";
import { LifecycleErrorText } from "./LifecycleErrorText";

const ISOLATIONS: SessionIsolation[] = ["worktree", "existing", "shared"];

const controlStyle: CSSProperties = {
  width: "100%",
  boxSizing: "border-box",
  background: "var(--ci-surface)",
  border: "1px solid var(--ci-border)",
  borderRadius: 7,
  padding: "6px 9px",
  color: "var(--ci-text)",
  fontSize: 11.5,
  textAlign: "start",
};

const buttonStyle: CSSProperties = {
  background: "none",
  border: "none",
  padding: "4px 8px",
  borderRadius: 6,
  fontSize: 11.5,
  fontWeight: 600,
  cursor: "pointer",
};

const hintStyle: CSSProperties = { fontSize: 10.5, color: "var(--ci-text-dim)", lineHeight: 1.5 };

function Field({ label, children }: { label: string; children: (id: string) => ReactNode }) {
  const id = useId();
  return (
    <div>
      <label htmlFor={id} style={{ display: "block", fontSize: 11, color: "var(--ci-text-muted)", fontWeight: 500, marginBottom: 4 }}>
        {label}
      </label>
      {children(id)}
    </div>
  );
}

/// 新建 Session 的内联表单：名称同时用于 session 名与 worktree 目录/分支，
/// 并决定 session 在独立 worktree、已有 worktree 还是仓库目录里运行。
export function NewSessionForm({ workspace, onClose }: { workspace: Workspace; onClose: () => void }) {
  const { t, isRtl } = useAppI18n();
  const isGlass = useSettingsStore((s) => isGlassTheme(s.settings.theme));
  const sessions = useSessionStore((s) => s.sessions);
  const groupName = useId();

  const repos = projectRepos(workspace);
  const [name, setName] = useState("");
  const [repo, setRepo] = useState(workspace.path);
  const [options, setOptions] = useState<RepoOptions | null>(null);
  const [isolation, setIsolation] = useState<SessionIsolation>(workspace.defaultIsolation ?? "worktree");
  const [baseBranch, setBaseBranch] = useState("");
  const [existingBranch, setExistingBranch] = useState("");
  const [existingWorktree, setExistingWorktree] = useState("");
  const [saveDefault, setSaveDefault] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<LifecycleError | null>(null);
  const [fallbackPath, setFallbackPath] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    loadRepoOptions(repo)
      .then((loaded) => {
        if (cancelled) return;
        setOptions(loaded);
        if (!loaded.isGit || !loaded.hasCommits) {
          setIsolation("shared");
          return;
        }
        const saved = workspace.defaultBaseBranch;
        setBaseBranch(
          saved && loaded.branches.some((branch) => branch.name === saved) ? saved : loaded.currentBranch ?? ""
        );
        setExistingWorktree(loaded.worktrees[0]?.path ?? "");
      })
      .catch((e) => {
        if (!cancelled) setError(toLifecycleError(e));
      });
    return () => { cancelled = true; };
  }, [repo, workspace.defaultBaseBranch]);

  const changeRepo = (path: string) => {
    setRepo(path);
    setOptions(null);
    setError(null);
    setExistingBranch("");
    setExistingWorktree("");
    setIsolation(workspace.defaultIsolation ?? "worktree");
  };

  const freeBranches = useMemo(() => {
    const branches = options?.branches ?? [];
    const local = new Set(branches.filter((branch) => !branch.remote).map((branch) => branch.name));
    return branches.filter((branch) => branch.remote
      ? !local.has(branch.name.slice(branch.name.indexOf("/") + 1))
      : !branch.checkedOutAt);
  }, [options]);

  const gitReady = !!options?.isGit && options.hasCommits;
  const isAvailable = (value: SessionIsolation) =>
    value === "shared" || (gitReady && (value === "worktree" || options.worktrees.length > 0));

  const targetFolder = isolation === "shared" ? repo : isolation === "existing" ? existingWorktree : "";
  const folderUser = targetFolder
    ? sessions.find((session) =>
        (session.status === "running" || session.status === "waiting") && isSameFolder(session.workdir, targetFolder))
    : undefined;

  const canSubmit = !busy && (options !== null || isolation === "shared") && isAvailable(isolation);

  const submit = async () => {
    if (!canSubmit) return;
    const choice: IsolationChoice =
      isolation === "shared"
        ? { isolation }
        : isolation === "existing"
        ? { isolation, existingWorktree, baseBranch: baseBranch || undefined }
        : { isolation, baseBranch: baseBranch || undefined, existingBranch: existingBranch || undefined };

    setBusy(true);
    setError(null);
    try {
      const created = await createSession({ workspace, name: name.trim(), choice, repoPath: repo });
      if (saveDefault && isolation !== "existing") {
        useWorkspaceStore.getState().updateWorkspace(workspace.id, {
          defaultIsolation: isolation,
          ...(isolation === "worktree" ? { defaultBaseBranch: baseBranch || undefined } : {}),
        });
      }
      if (created.fallbackPath) {
        setFallbackPath(created.fallbackPath);
      } else {
        onClose();
      }
    } catch (e) {
      setError(toLifecycleError(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <motion.div
      initial={{ opacity: 0, height: 0 }}
      animate={{ opacity: 1, height: "auto" }}
      exit={{ opacity: 0, height: 0 }}
      transition={{ duration: 0.18 }}
      style={{ overflow: "hidden" }}
    >
      <form
        onSubmit={(e) => { e.preventDefault(); void submit(); }}
        onKeyDown={(e) => {
          if (e.key !== "Escape") return;
          e.stopPropagation();
          onClose();
        }}
        style={{
          background: "var(--ci-surface)",
          border: "1px solid var(--ci-toolbar-border)",
          borderRadius: 10,
          padding: 10,
          display: "flex",
          flexDirection: "column",
          gap: 8,
          marginBottom: 6,
          textShadow: isGlass ? "var(--ci-glass-text-shadow)" : "none",
        }}
      >
        {fallbackPath ? (
          <>
            <div role="status" style={{ ...hintStyle, color: "var(--ci-text)" }}>
              {t("isolation.locationFallback", { path: fallbackPath })}
            </div>
            <div style={{ display: "flex", justifyContent: "flex-end" }}>
              <button type="button" autoFocus onClick={onClose} style={{ ...buttonStyle, color: "var(--ci-accent)" }}>
                {t("common.close")}
              </button>
            </div>
          </>
        ) : (
          <>
            <Field label={t("session.newNameLabel")}>
              {(id) => (
                <input
                  id={id}
                  autoFocus
                  value={name}
                  dir={isRtl ? "rtl" : "ltr"}
                  onChange={(e) => setName(e.target.value)}
                  placeholder={t("session.newNamePlaceholder")}
                  style={controlStyle}
                />
              )}
            </Field>

            {repos.length > 1 && (
              <Field label={t("projects.repositories.label")}>
                {(id) => (
                  <select id={id} value={repo} disabled={busy} onChange={(e) => changeRepo(e.target.value)} style={controlStyle}>
                    {repos.map((path) => (
                      <option key={path} value={path}>{`${pathBasename(path)} - ${path}`}</option>
                    ))}
                  </select>
                )}
              </Field>
            )}

            <fieldset style={{ border: "none", margin: 0, padding: 0, minWidth: 0 }}>
              <legend style={{ padding: 0, fontSize: 11, color: "var(--ci-text-muted)", fontWeight: 500, marginBottom: 4 }}>
                {t("isolation.label")}
              </legend>
              {ISOLATIONS.map((value) => {
                const available = isAvailable(value);
                return (
                  <label
                    key={value}
                    style={{
                      display: "flex",
                      alignItems: "baseline",
                      gap: 6,
                      padding: "3px 0",
                      fontSize: 11.5,
                      color: available ? "var(--ci-text)" : "var(--ci-text-dim)",
                      cursor: available ? "pointer" : "default",
                    }}
                  >
                    <input
                      type="radio"
                      name={groupName}
                      checked={isolation === value}
                      disabled={!available || busy}
                      onChange={() => { setIsolation(value); setError(null); }}
                    />
                    <span>
                      {t(`isolation.${value}`)}
                      <span style={{ ...hintStyle, display: "block" }}>{t(`isolation.${value}Hint`)}</span>
                    </span>
                  </label>
                );
              })}
            </fieldset>

            {options && !options.isGit && <div style={hintStyle}>{t("isolation.notGit")}</div>}
            {options?.isGit && !options.hasCommits && <div style={hintStyle}>{t("isolation.errors.noCommits")}</div>}

            {gitReady && isolation === "worktree" && (
              <Field label={t("isolation.branch")}>
                {(id) => (
                  <select id={id} value={existingBranch} disabled={busy} onChange={(e) => setExistingBranch(e.target.value)} style={controlStyle}>
                    <option value="">{t("isolation.newBranch")}</option>
                    {freeBranches.map((branch) => (
                      <option key={branch.name} value={branch.name}>{branch.name}</option>
                    ))}
                  </select>
                )}
              </Field>
            )}

            {gitReady && isolation === "existing" && (
              <Field label={t("isolation.worktreeFolder")}>
                {(id) => (
                  <select id={id} value={existingWorktree} disabled={busy} onChange={(e) => setExistingWorktree(e.target.value)} style={controlStyle}>
                    {options.worktrees.map((worktree) => (
                      <option key={worktree.path} value={worktree.path}>
                        {worktree.branch ? `${worktree.branch} - ${worktree.path}` : worktree.path}
                      </option>
                    ))}
                  </select>
                )}
              </Field>
            )}

            {gitReady && isolation !== "shared" && (
              <Field label={t(isolation === "worktree" && !existingBranch ? "isolation.startFrom" : "isolation.compareWith")}>
                {(id) => (
                  <select id={id} value={baseBranch} disabled={busy} onChange={(e) => setBaseBranch(e.target.value)} style={controlStyle}>
                    {!options.currentBranch && <option value="">{t("isolation.currentCommit")}</option>}
                    {options.branches.map((branch) => (
                      <option key={branch.name} value={branch.name}>{branch.name}</option>
                    ))}
                  </select>
                )}
              </Field>
            )}

            {folderUser && (
              <div role="status" style={{ ...hintStyle, color: "var(--ci-yellow-dark)" }}>
                {t("isolation.folderInUse", { name: folderUser.name })}
              </div>
            )}

            {isolation !== "existing" && (
              <label style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 11, color: "var(--ci-text-muted)", cursor: "pointer" }}>
                <input type="checkbox" checked={saveDefault} disabled={busy} onChange={(e) => setSaveDefault(e.target.checked)} />
                {t("isolation.saveDefault")}
              </label>
            )}

            {error && <LifecycleErrorText error={error} />}

            <div style={{ display: "flex", gap: 6, justifyContent: "flex-end" }}>
              <button type="button" onClick={onClose} style={{ ...buttonStyle, color: "var(--ci-text-muted)" }}>
                {t("common.cancel")}
              </button>
              <button
                type="submit"
                disabled={!canSubmit}
                style={{
                  ...buttonStyle,
                  color: canSubmit ? "var(--ci-accent)" : "var(--ci-text-dim)",
                  cursor: canSubmit ? "pointer" : "default",
                }}
              >
                {busy ? t("common.processing") : t("common.create")}
              </button>
            </div>
          </>
        )}
      </form>
    </motion.div>
  );
}
