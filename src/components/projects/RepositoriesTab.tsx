import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useAppI18n } from "../../i18n";
import { isSameFolder } from "../../services/paths";
import { registerRepo, removeProjectRepo, sessionsInRepo } from "../../services/sessionLifecycle";
import { useSessionStore } from "../../store/sessionStore";
import { pathBasename, projectRepos, useWorkspaceStore } from "../../store/workspaceStore";
import { descriptionStyle } from "../settings/controls";
import { buttonStyle, RemoveButton, rowStyle, type ProjectTabProps } from "./parts";

export function RepositoriesTab({ project, reload }: ProjectTabProps) {
  const { t } = useAppI18n();
  const sessions = useSessionStore((s) => s.sessions);
  const [problem, setProblem] = useState("");
  const repos = projectRepos(project);

  const addRepo = async () => {
    setProblem("");
    const path = (await invoke<string>("pick_folder").catch(() => {
      setProblem(t("workspace.openFolderPickerFailed"));
      return "";
    })).trim();
    if (!path) return;
    if (repos.some((repo) => isSameFolder(repo, path))) {
      setProblem(t("projects.repositories.duplicate"));
      return;
    }
    useWorkspaceStore.getState().addRepo(project.id, path);
    await registerRepo(project.id, path);
    await reload();
  };

  return (
    <div>
      <div style={{ display: "flex", alignItems: "flex-start", gap: 12, marginBottom: 8 }}>
        <p style={{ ...descriptionStyle, margin: 0, flex: 1 }}>{t("projects.repositories.description")}</p>
        <button type="button" onClick={() => { void addRepo(); }} style={buttonStyle}>{t("projects.repositories.add")}</button>
      </div>
      {problem && <div role="alert" style={{ fontSize: 12, color: "var(--ci-deleted-text)" }}>{problem}</div>}
      <ul style={{ listStyle: "none", margin: 0, padding: 0 }}>
        {repos.map((repo, index) => {
          const count = sessionsInRepo(sessions, project, repo).length;
          const kept = repos.length === 1 ? "projects.repositories.last" : count > 0 ? "projects.repositories.hasSessions" : null;
          return (
            <li key={repo} style={rowStyle}>
              <div style={{ flex: 1, minWidth: 0 }}>
                <div style={{ fontSize: 13, fontWeight: 600, color: "var(--ci-text)" }}>
                  <bdi>{pathBasename(repo)}</bdi>
                  {index === 0 && repos.length > 1 && <span style={{ ...descriptionStyle, fontWeight: 400 }}> · {t("projects.repositories.main")}</span>}
                </div>
                <div dir="ltr" style={{ ...descriptionStyle, overflowWrap: "anywhere", userSelect: "text" }}>{repo}</div>
                <div style={descriptionStyle}>
                  {t("projects.repositories.sessions", { sessions: count })}
                  {kept && ` · ${t(kept)}`}
                </div>
              </div>
              {!kept && (
                <RemoveButton
                  name={pathBasename(repo)}
                  onRemove={() => {
                    if (removeProjectRepo(project.id, repo)) void reload();
                  }}
                />
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
