import { useAppI18n } from "../../i18n";
import { PERMISSION_MODES, type PermissionMode } from "../../store/sessionStore";

export function PermissionModePicker({
  value,
  disabled,
  onChange,
}: {
  value: PermissionMode;
  disabled: boolean;
  onChange: (mode: PermissionMode) => void;
}) {
  const { t } = useAppI18n();
  return (
    <div style={{ display: "flex", flexDirection: "column", alignItems: "center", gap: 6 }}>
      <div
        role="group"
        aria-label={t("permission.label")}
        style={{ display: "flex", gap: 6, flexWrap: "wrap", justifyContent: "center" }}
      >
        {PERMISSION_MODES.map((mode) => {
          const selected = mode === value;
          const danger = mode === "bypass";
          return (
            <button
              key={mode}
              type="button"
              aria-pressed={selected}
              disabled={disabled}
              title={t(`permission.${mode}Hint`)}
              onClick={() => onChange(mode)}
              style={{
                fontSize: 10, padding: "3px 10px", borderRadius: 99,
                background: selected
                  ? (danger ? "rgba(239,68,68,0.14)" : "var(--ci-accent-bg)")
                  : "var(--ci-pty-btn-bg)",
                border: `1px solid ${selected
                  ? (danger ? "rgba(239,68,68,0.5)" : "var(--ci-accent-bdr)")
                  : "var(--ci-pty-btn-border)"}`,
                color: selected
                  ? (danger ? "#ef4444" : "var(--ci-accent)")
                  : "var(--ci-pty-btn-text)",
                fontWeight: selected ? 600 : 400,
                cursor: disabled ? "default" : "pointer",
                opacity: disabled ? 0.7 : 1,
              }}
            >
              {t(`permission.${mode}`)}
            </button>
          );
        })}
      </div>
      <div style={{ fontSize: 10, textAlign: "center", color: value === "bypass" ? "#ef4444" : "var(--ci-text-dim)" }}>
        {t(`permission.${value}Hint`)}
      </div>
    </div>
  );
}

/// 终端退出栏使用的紧凑版本，配色固定为深色终端背景
export function PermissionModeDropdown({
  value,
  onChange,
}: {
  value: PermissionMode;
  onChange: (mode: PermissionMode) => void;
}) {
  const { t } = useAppI18n();
  return (
    <select
      value={value}
      aria-label={t("permission.label")}
      title={t(`permission.${value}Hint`)}
      onChange={(event) => onChange(event.target.value as PermissionMode)}
      style={{
        padding: "5px 8px", borderRadius: 8, fontSize: 12,
        border: "1px solid rgba(148,163,184,0.35)",
        background: "#1e293b",
        color: value === "bypass" ? "#f87171" : "#e2e8f0",
      }}
    >
      {PERMISSION_MODES.map((mode) => (
        <option key={mode} value={mode}>{t(`permission.${mode}`)}</option>
      ))}
    </select>
  );
}
