import { useEffect, useId, useState, type CSSProperties, type ReactNode } from "react";

/// Shared building blocks for the settings pages.

export function SettingsSection({ title, children }: { title: string; children: ReactNode }) {
  const headingId = useId();
  return (
    <section aria-labelledby={headingId}>
      <h2 id={headingId} style={{ fontSize: 13, fontWeight: 700, color: "var(--ci-text)", marginBottom: 8 }}>{title}</h2>
      <div style={{ padding: "4px 14px", background: "var(--ci-surface-hi)", border: "1px solid var(--ci-border)", borderRadius: 10 }}>
        {children}
      </div>
    </section>
  );
}

const rowStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  justifyContent: "space-between",
  gap: 16,
  width: "100%",
  padding: "10px 0",
};

export const descriptionStyle: CSSProperties = { fontSize: 12, color: "var(--ci-text-muted)", lineHeight: 1.5, marginTop: 2 };

export function ToggleRow({ label, description, value, disabled = false, onChange }: {
  label: string;
  description?: string;
  value: boolean;
  disabled?: boolean;
  onChange: (value: boolean) => void;
}) {
  const labelId = useId();
  const descriptionId = useId();
  return (
    <button
      type="button"
      role="switch"
      aria-checked={value}
      aria-labelledby={labelId}
      aria-describedby={description ? descriptionId : undefined}
      disabled={disabled}
      onClick={() => onChange(!value)}
      style={{ ...rowStyle, background: "none", border: "none", textAlign: "start", cursor: disabled ? "default" : "pointer", opacity: disabled ? 0.56 : 1 }}
    >
      <span style={{ flex: 1, minWidth: 0 }}>
        <span id={labelId} style={{ display: "block", fontSize: 13, fontWeight: 600, color: "var(--ci-text)" }}>{label}</span>
        {description && <span id={descriptionId} style={{ ...descriptionStyle, display: "block" }}>{description}</span>}
      </span>
      <span
        aria-hidden
        style={{
          width: 36,
          height: 20,
          borderRadius: 99,
          flexShrink: 0,
          background: value ? "var(--ci-accent)" : "rgba(120,120,128,0.4)",
          direction: "ltr",
          padding: 2,
          boxSizing: "border-box",
        }}
      >
        <span style={{
          display: "block",
          width: 16,
          height: 16,
          borderRadius: "50%",
          background: "#fff",
          boxShadow: "0 1px 3px rgba(0,0,0,0.3)",
          transform: value ? "translateX(16px)" : "none",
          transition: "transform 0.15s",
        }} />
      </span>
    </button>
  );
}

/// Radio group of labelled cards. Native radios give arrow-key support for free.
export function ChoiceGroup<T extends string>({ label, value, options, onChange }: {
  label: string;
  value: T;
  options: { value: T; label: string; preview?: ReactNode }[];
  onChange: (value: T) => void;
}) {
  const name = useId();
  return (
    <div role="radiogroup" aria-label={label} style={{ display: "flex", flexWrap: "wrap", gap: 10, padding: "10px 0" }}>
      {options.map((option) => {
        const active = option.value === value;
        return (
          <label key={option.value} className="ci-choice" style={{ position: "relative", cursor: "pointer" }}>
            <input
              type="radio"
              name={name}
              value={option.value}
              checked={active}
              onChange={() => onChange(option.value)}
              style={{ position: "absolute", inset: 0, opacity: 0, cursor: "pointer" }}
            />
            <span style={{
              display: "flex",
              flexDirection: "column",
              gap: 6,
              padding: option.preview ? 6 : "6px 12px",
              borderRadius: 8,
              border: `1px solid ${active ? "var(--ci-accent)" : "var(--ci-border-med)"}`,
              background: active ? "var(--ci-accent-bg)" : "transparent",
              color: active ? "var(--ci-accent)" : "var(--ci-text)",
              fontSize: 12,
              fontWeight: active ? 700 : 500,
              textAlign: "center",
            }}>
              {option.preview}
              {option.label}
            </span>
          </label>
        );
      })}
    </div>
  );
}

/// Text setting that saves on Enter or when focus leaves, never per keystroke.
/// `validate` returns an error message to keep the draft unsaved.
export function TextRow({ label, description, value, placeholder, status, validate, onSave }: {
  label: string;
  description?: string;
  value: string;
  placeholder?: string;
  status?: ReactNode;
  validate?: (value: string) => string | null;
  onSave: (value: string) => void;
}) {
  const inputId = useId();
  const descriptionId = useId();
  const [draft, setDraft] = useState(value);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setDraft(value);
    setError(null);
  }, [value]);

  const commit = () => {
    const next = draft.trim();
    const problem = validate?.(next) ?? null;
    setError(problem);
    if (problem) return;
    setDraft(next);
    if (next !== value) onSave(next);
  };

  return (
    <div style={{ padding: "10px 0" }}>
      <div style={{ display: "flex", alignItems: "baseline", justifyContent: "space-between", gap: 12 }}>
        <label htmlFor={inputId} style={{ fontSize: 13, fontWeight: 600, color: "var(--ci-text)" }}>{label}</label>
        {status}
      </div>
      <input
        id={inputId}
        dir="ltr"
        value={draft}
        placeholder={placeholder}
        spellCheck={false}
        autoComplete="off"
        aria-invalid={!!error}
        aria-describedby={descriptionId}
        onChange={(event) => setDraft(event.currentTarget.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Enter") commit();
        }}
        style={{
          width: "100%",
          boxSizing: "border-box",
          marginTop: 6,
          padding: "7px 10px",
          borderRadius: 8,
          border: `1px solid ${error ? "var(--ci-red)" : "var(--ci-border-med)"}`,
          background: "var(--ci-surface)",
          color: "var(--ci-text)",
          fontFamily: "'JetBrains Mono', 'Cascadia Code', monospace",
          fontSize: 12,
          userSelect: "text",
        }}
      />
      <div
        id={descriptionId}
        role={error ? "alert" : undefined}
        style={{ ...descriptionStyle, marginTop: 4, ...(error ? { color: "var(--ci-red)" } : {}) }}
      >
        {error ?? description}
      </div>
    </div>
  );
}
