import { useEffect, useId, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useAppI18n } from "../../i18n";
import { IS_MACOS } from "../../services/platform";
import { useSettingsStore } from "../../store/settingsStore";

function SwitchRow({
  label,
  description,
  checked,
  disabled = false,
  onChange,
}: {
  label: string;
  description: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  const id = useId();
  return (
    <div style={{ display: "flex", alignItems: "center", gap: 16, padding: "10px 0", opacity: disabled ? 0.56 : 1 }}>
      <label htmlFor={id} style={{ flex: 1, minWidth: 0 }}>
        <span style={{ display: "block", fontSize: 14, fontWeight: 600, color: "var(--ci-text)" }}>{label}</span>
        <span id={`${id}-description`} style={{ display: "block", marginTop: 2, fontSize: 11, lineHeight: 1.6, color: "var(--ci-text-muted)" }}>
          {description}
        </span>
      </label>
      <input
        id={id}
        type="checkbox"
        role="switch"
        aria-describedby={`${id}-description`}
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.currentTarget.checked)}
        style={{ width: 18, height: 18, flexShrink: 0, accentColor: "var(--ci-accent)" }}
      />
    </div>
  );
}

export function WindowSettings() {
  const { t } = useAppI18n();
  const keepRunningInTray = useSettingsStore((s) => s.settings.keepRunningInTray);
  const patchSettings = useSettingsStore((s) => s.patchSettings);
  // null while the system has not reported the current state.
  const [startWithSystem, setStartWithSystem] = useState<boolean | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    invoke<boolean>("get_start_with_system")
      .then(setStartWithSystem)
      .catch((reason) => setError(String(reason)));
  }, []);

  const changeStartWithSystem = (enabled: boolean) => {
    const previous = startWithSystem;
    setStartWithSystem(null);
    setError("");
    invoke<boolean>("set_start_with_system", { enabled })
      .then(setStartWithSystem)
      .catch((reason) => {
        setStartWithSystem(previous);
        setError(String(reason));
      });
  };

  return (
    <section>
      <h3 style={{ marginBottom: 10, fontSize: 11, fontWeight: 700, letterSpacing: "0.08em", textTransform: "uppercase", color: "var(--ci-text-dim)" }}>
        {t("settings.window.title")}
      </h3>
      <div style={{ padding: "4px 14px", background: "var(--ci-surface-hi)", borderRadius: 14 }}>
        {/* Closing the window never quits on macOS. */}
        {!IS_MACOS && (
          <SwitchRow
            label={t("settings.window.keepInTray")}
            description={t("settings.window.keepInTrayDescription")}
            checked={keepRunningInTray}
            onChange={(enabled) => patchSettings({ keepRunningInTray: enabled })}
          />
        )}
        <SwitchRow
          label={t("settings.window.startWithSystem")}
          description={t("settings.window.startWithSystemDescription")}
          checked={startWithSystem ?? false}
          disabled={startWithSystem === null}
          onChange={changeStartWithSystem}
        />
        {error && (
          <p role="alert" style={{ padding: "0 0 10px", fontSize: 11, color: "var(--ci-deleted-text)" }}>
            {t("settings.window.startWithSystemFailed", { error })}
          </p>
        )}
      </div>
    </section>
  );
}
