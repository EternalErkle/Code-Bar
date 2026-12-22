import { useEffect, useState } from "react";
import { useAppI18n } from "../../i18n";
import {
  copyClaudeMemory,
  findClaudeMemory,
  loadProjectContext,
  pickProjectKnowledge,
  readProjectMemory,
  removeProjectKnowledge,
  removeProjectMemory,
  saveProjectInstructions,
  saveProjectMemory,
  toProjectError,
  type ClaudeMemory,
  type ProjectError,
} from "../../services/projectContext";
import { useSessionStore } from "../../store/sessionStore";
import { RUNNER_LABELS, type RunnerType } from "../../store/settingsStore";
import { pathBasename, useWorkspaceStore } from "../../store/workspaceStore";
import { descriptionStyle, ToggleRow } from "../settings/controls";
import { buttonStyle, FileMeta, ProjectErrorText, RemoveButton, rowStyle, TextEditor, type ProjectTabProps } from "./parts";

const nameStyle = {
  fontSize: 13,
  fontWeight: 600,
  color: "var(--ci-text)",
  overflow: "hidden",
  textOverflow: "ellipsis",
  whiteSpace: "nowrap",
} as const;

export function InstructionsTab({ project, context, reload, pendingSave }: ProjectTabProps) {
  const { t } = useAppI18n();
  return (
    <TextEditor
      label={t("projects.instructions.label")}
      description={t("projects.instructions.description")}
      initialText={context.instructions}
      save={(text, base) => saveProjectInstructions(project.id, text, base)}
      load={async () => (await loadProjectContext(project.id)).instructions}
      onSaved={() => { void reload(); }}
      pendingSave={pendingSave}
    />
  );
}

export function KnowledgeTab({ project, context, reload }: ProjectTabProps) {
  const { t } = useAppI18n();
  const [errors, setErrors] = useState<ProjectError[]>([]);

  const change = async (action: () => Promise<ProjectError[] | void>) => {
    try {
      setErrors((await action()) ?? []);
    } catch (e) {
      setErrors([toProjectError(e)]);
    }
    await reload();
  };

  return (
    <div>
      <div style={{ display: "flex", alignItems: "flex-start", gap: 12, marginBottom: 8 }}>
        <p style={{ ...descriptionStyle, margin: 0, flex: 1 }}>{t("projects.knowledge.description")}</p>
        <button type="button" onClick={() => { void change(() => pickProjectKnowledge(project.id)); }} style={buttonStyle}>
          {t("projects.knowledge.add")}
        </button>
      </div>
      {errors.map((error, index) => <ProjectErrorText key={index} error={error} />)}
      {context.knowledge.length === 0 && <p style={descriptionStyle}>{t("projects.knowledge.empty")}</p>}
      <ul style={{ listStyle: "none", margin: 0, padding: 0 }}>
        {context.knowledge.map((file) => (
          <li key={file.name} style={rowStyle}>
            <div style={{ flex: 1, minWidth: 0 }}>
              <div dir="auto" title={file.name} style={nameStyle}>{file.name}</div>
              <FileMeta file={file} />
            </div>
            <button
              type="button"
              aria-label={`${t("projects.knowledge.replace")}: ${file.name}`}
              onClick={() => { void change(() => pickProjectKnowledge(project.id, file.name)); }}
              style={buttonStyle}
            >
              {t("projects.knowledge.replace")}
            </button>
            <RemoveButton
              name={file.name}
              onRemove={() => { void change(() => removeProjectKnowledge(project.id, file.name)); }}
            />
          </li>
        ))}
      </ul>
    </div>
  );
}

/// Where Claude keeps its memory. It stays where it is until the user turns this on, and what
/// Claude already has can be copied over first.
function MemoryLocation({ project, reload }: Pick<ProjectTabProps, "project" | "reload">) {
  const { t } = useAppI18n();
  const [found, setFound] = useState<ClaudeMemory[]>([]);
  const [copied, setCopied] = useState<number | null>(null);
  const [error, setError] = useState<ProjectError | null>(null);

  useEffect(() => {
    let cancelled = false;
    findClaudeMemory(project.id)
      .then((memory) => { if (!cancelled) setFound(memory); })
      .catch((e) => { if (!cancelled) setError(toProjectError(e)); });
    return () => { cancelled = true; };
  }, [project.id]);

  const copy = async () => {
    setError(null);
    try {
      setCopied(await copyClaudeMemory(project.id));
      await reload();
    } catch (e) {
      setError(toProjectError(e));
    }
  };

  return (
    <section
      aria-label={t("projects.memory.location")}
      style={{ padding: "2px 14px", background: "var(--ci-surface-hi)", border: "1px solid var(--ci-border)", borderRadius: 10, flexShrink: 0 }}
    >
      {found.length > 0 && (
        <div style={{ ...rowStyle, alignItems: "flex-start" }}>
          <div style={{ ...descriptionStyle, marginTop: 0, flex: 1, minWidth: 0 }}>
            {found.map((memory) => (
              <div key={memory.repoPath} title={memory.repoPath}>
                {t("projects.memory.found", { files: memory.files, repo: pathBasename(memory.repoPath) })}
              </div>
            ))}
            <div role="status">
              {copied === null ? t("projects.memory.copyHint") : t("projects.memory.copied", { files: copied })}
            </div>
          </div>
          <button type="button" onClick={() => { void copy(); }} style={buttonStyle}>{t("projects.memory.copy")}</button>
        </div>
      )}
      {error && <ProjectErrorText error={error} />}
      <ToggleRow
        label={t("projects.memory.useProject")}
        description={t("projects.memory.useProjectHint")}
        value={project.projectMemory ?? false}
        onChange={(projectMemory) => {
          useWorkspaceStore.getState().updateWorkspace(project.id, { projectMemory });
          void reload();
        }}
      />
    </section>
  );
}

export function MemoryTab({ project, context, reload, pendingSave }: ProjectTabProps) {
  const { t } = useAppI18n();
  const [open, setOpen] = useState<{ name: string; text: string } | null>(null);
  const [error, setError] = useState<ProjectError | null>(null);

  const openFile = async (name: string) => {
    if (pendingSave.current && !(await pendingSave.current())) return;
    setError(null);
    try {
      setOpen({ name, text: await readProjectMemory(project.id, name) });
    } catch (e) {
      setOpen(null);
      setError(toProjectError(e));
    }
  };

  const removeFile = async (name: string) => {
    setError(null);
    try {
      await removeProjectMemory(project.id, name);
      if (open?.name === name) setOpen(null);
    } catch (e) {
      setError(toProjectError(e));
    }
    await reload();
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 10, flex: 1, minHeight: 0 }}>
      <p style={{ ...descriptionStyle, margin: 0 }}>{t("projects.memory.description")}</p>
      <MemoryLocation project={project} reload={reload} />
      {error && <ProjectErrorText error={error} />}
      {context.memory.length === 0 ? (
        <p style={descriptionStyle}>{t("projects.memory.empty")}</p>
      ) : (
        <ul aria-label={t("projects.memory.files")} style={{ listStyle: "none", margin: 0, padding: 0, maxHeight: 180, overflowY: "auto", flexShrink: 0 }}>
          {context.memory.map((file) => (
            <li key={file.name} style={rowStyle}>
              <button
                type="button"
                aria-pressed={open?.name === file.name}
                onClick={() => { void openFile(file.name); }}
                style={{ flex: 1, minWidth: 0, background: "none", border: "none", padding: 0, textAlign: "start", cursor: "pointer" }}
              >
                <span style={{ ...nameStyle, display: "block", color: open?.name === file.name ? "var(--ci-accent)" : nameStyle.color }}>
                  {file.name}
                </span>
                <FileMeta file={file} />
              </button>
              <RemoveButton name={file.name} onRemove={() => { void removeFile(file.name); }} />
            </li>
          ))}
        </ul>
      )}
      {open && (
        <TextEditor
          key={open.name}
          label={open.name}
          initialText={open.text}
          save={(text, base) => saveProjectMemory(project.id, open.name, text, base)}
          load={() => readProjectMemory(project.id, open.name)}
          onSaved={() => { void reload(); }}
          pendingSave={pendingSave}
        />
      )}
    </div>
  );
}

export function HistoryTab({ project, context }: ProjectTabProps) {
  const { t, locale } = useAppI18n();
  const sessions = useSessionStore((s) => s.sessions);
  const entries = [
    ...sessions.filter((session) => session.workspaceId === project.id).map((session) => ({
      id: session.id,
      name: session.name,
      runnerType: session.runner.type as string,
      branch: session.branchName ?? null,
      task: session.firstTask ?? session.currentTask,
      date: session.createdAt,
      open: true,
    })),
    ...[...context.history].reverse().map((entry) => ({
      id: entry.sessionId,
      name: entry.name,
      runnerType: entry.runnerType,
      branch: entry.branch,
      task: entry.firstTask,
      date: entry.closedAt,
      open: false,
    })),
  ];

  return (
    <div>
      <p style={{ ...descriptionStyle, margin: 0 }}>{t("projects.history.description")}</p>
      {entries.length === 0 && <p style={descriptionStyle}>{t("projects.history.empty")}</p>}
      <ul style={{ listStyle: "none", margin: 0, padding: 0 }}>
        {entries.map((entry) => (
          <li key={`${entry.open}-${entry.id}`} style={{ ...rowStyle, alignItems: "flex-start" }}>
            <div style={{ flex: 1, minWidth: 0 }}>
              <div dir="auto" style={nameStyle}>{entry.name}</div>
              <div dir="auto" title={entry.task} style={{ ...descriptionStyle, display: "-webkit-box", WebkitLineClamp: 2, WebkitBoxOrient: "vertical", overflow: "hidden" }}>
                {entry.task || t("projects.history.noTask")}
              </div>
              <div style={{ ...descriptionStyle, fontSize: 11, color: "var(--ci-text-dim)" }}>
                {[
                  RUNNER_LABELS[entry.runnerType as RunnerType] ?? entry.runnerType,
                  entry.branch,
                  new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(entry.date),
                ].filter(Boolean).join(" · ")}
              </div>
            </div>
            <span style={{ ...descriptionStyle, marginTop: 0, flexShrink: 0 }}>
              {t(entry.open ? "projects.history.open" : "projects.history.closed")}
            </span>
          </li>
        ))}
      </ul>
    </div>
  );
}
