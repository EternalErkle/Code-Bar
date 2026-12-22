import { useEffect, useId, useState, type CSSProperties, type MutableRefObject } from "react";
import { useAppI18n } from "../../i18n";
import { toProjectError, type ContextFile, type ProjectContext, type ProjectError } from "../../services/projectContext";
import type { Workspace } from "../../store/workspaceStore";
import { descriptionStyle } from "../settings/controls";

/// Saves the open edit and resolves to false when that failed. Null when nothing is unsaved.
export type PendingSave = MutableRefObject<(() => Promise<boolean>) | null>;

export interface ProjectTabProps {
  project: Workspace;
  context: ProjectContext;
  reload: () => Promise<void>;
  pendingSave: PendingSave;
}

export const buttonStyle: CSSProperties = {
  padding: "5px 12px",
  borderRadius: 7,
  border: "1px solid var(--ci-border-med)",
  background: "var(--ci-btn-ghost-bg)",
  color: "var(--ci-text)",
  fontSize: 12,
  fontWeight: 600,
  cursor: "pointer",
  flexShrink: 0,
};

export const rowStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: 10,
  padding: "8px 0",
  borderBottom: "1px solid var(--ci-toolbar-border)",
};

export function ProjectErrorText({ error }: { error: ProjectError }) {
  const { t, i18n } = useAppI18n();
  const key = `projects.errors.${error.code}`;
  return (
    <div role="alert" style={{ fontSize: 12, color: "var(--ci-deleted-text)", lineHeight: 1.5 }}>
      {t(i18n.exists(key) ? key : "projects.errors.io")}
      {error.detail && (
        <div dir="ltr" style={{ fontFamily: "monospace", fontSize: 11, overflowWrap: "anywhere", userSelect: "text" }}>
          {error.detail}
        </div>
      )}
    </div>
  );
}

/// Asks for a second click instead of opening another dialog on top of the page.
export function RemoveButton({ name, onRemove }: { name: string; onRemove: () => void }) {
  const { t } = useAppI18n();
  const [armed, setArmed] = useState(false);
  const label = t(armed ? "projects.confirmRemoveFile" : "projects.removeFile");
  return (
    <button
      type="button"
      aria-label={`${label}: ${name}`}
      onBlur={() => setArmed(false)}
      onClick={() => {
        setArmed(!armed);
        if (armed) onRemove();
      }}
      style={{ ...buttonStyle, ...(armed ? { color: "var(--ci-deleted-text)", background: "var(--ci-deleted-bg)" } : {}) }}
    >
      {label}
    </button>
  );
}

export function FileMeta({ file }: { file: ContextFile }) {
  const { locale } = useAppI18n();
  const size = new Intl.NumberFormat(locale, { maximumFractionDigits: 1 }).format(file.size / 1024);
  const date = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(file.modifiedMs);
  return <span style={{ ...descriptionStyle, marginTop: 0 }}>{size} KB · {date}</span>;
}

/// Text file editor. Agents write to the same files, so a save names the text it started
/// from and the user decides what to keep when the file changed meanwhile.
export function TextEditor({ label, description, initialText, save, load, onSaved, pendingSave }: {
  label: string;
  description?: string;
  initialText: string;
  save: (text: string, base: string) => Promise<void>;
  load: () => Promise<string>;
  onSaved: () => void;
  pendingSave: PendingSave;
}) {
  const { t } = useAppI18n();
  const inputId = useId();
  const [base, setBase] = useState(initialText);
  const [draft, setDraft] = useState(initialText);
  const [error, setError] = useState<ProjectError | null>(null);
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState(false);
  const dirty = draft !== base;

  const saveOver = async (expected: string) => {
    setSaving(true);
    setError(null);
    try {
      await save(draft, expected);
      setBase(draft);
      setSaved(true);
      onSaved();
      return true;
    } catch (e) {
      setError(toProjectError(e));
      return false;
    } finally {
      setSaving(false);
    }
  };

  const resolveChange = async (keepMine: boolean) => {
    try {
      const current = await load();
      setBase(current);
      setError(null);
      if (keepMine) await saveOver(current);
      else setDraft(current);
    } catch (e) {
      setError(toProjectError(e));
    }
  };

  useEffect(() => {
    pendingSave.current = dirty ? () => saveOver(base) : null;
    return () => { pendingSave.current = null; };
  });

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 8, flex: 1, minHeight: 0 }}>
      <label htmlFor={inputId} style={{ fontSize: 13, fontWeight: 600, color: "var(--ci-text)" }}>{label}</label>
      {description && <div style={{ ...descriptionStyle, marginTop: 0 }}>{description}</div>}
      <textarea
        id={inputId}
        dir="auto"
        value={draft}
        spellCheck={false}
        onChange={(event) => {
          setDraft(event.currentTarget.value);
          setSaved(false);
        }}
        style={{
          flex: 1,
          minHeight: 160,
          resize: "none",
          boxSizing: "border-box",
          padding: 10,
          borderRadius: 8,
          border: "1px solid var(--ci-border-med)",
          background: "var(--ci-surface)",
          color: "var(--ci-text)",
          fontFamily: "'JetBrains Mono', 'Cascadia Code', monospace",
          fontSize: 12,
          lineHeight: 1.6,
          userSelect: "text",
        }}
      />
      {error && <ProjectErrorText error={error} />}
      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
        <span role="status" style={{ ...descriptionStyle, marginTop: 0, flex: 1 }}>
          {dirty ? t("projects.editor.unsaved") : saved ? t("projects.editor.saved") : ""}
        </span>
        {error?.code === "changed" && (
          <>
            <button type="button" disabled={saving} onClick={() => { void resolveChange(false); }} style={buttonStyle}>
              {t("projects.editor.loadNewer")}
            </button>
            <button type="button" disabled={saving} onClick={() => { void resolveChange(true); }} style={buttonStyle}>
              {t("projects.editor.keepMine")}
            </button>
          </>
        )}
        {dirty && (
          <button
            type="button"
            disabled={saving}
            onClick={() => {
              setDraft(base);
              setError(null);
            }}
            style={buttonStyle}
          >
            {t("projects.editor.discard")}
          </button>
        )}
        <button
          type="button"
          disabled={!dirty || saving}
          onClick={() => { void saveOver(base); }}
          style={{ ...buttonStyle, color: "var(--ci-accent)", opacity: dirty ? 1 : 0.5 }}
        >
          {t(saving ? "common.saving" : "common.save")}
        </button>
      </div>
    </div>
  );
}
