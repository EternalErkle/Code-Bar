import { useId } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useAppI18n } from "../../i18n";
import { useSettingsStore } from "../../store/settingsStore";

export function WorktreeLocationSetting() {
  const { t } = useAppI18n();
  const id = useId();
  const location = useSettingsStore((s) => s.settings.worktreeLocation);
  const patchSettings = useSettingsStore((s) => s.patchSettings);

  const browse = async () => {
    const picked = await invoke<string>("pick_folder").catch(() => "");
    if (picked.trim()) patchSettings({ worktreeLocation: picked.trim() });
  };

  const buttonStyle = {
    border: "1px solid var(--ci-border)",
    background: "var(--ci-surface)",
    color: "var(--ci-text)",
    borderRadius: 8,
    padding: "6px 12px",
    fontSize: 12,
    cursor: "pointer",
    flexShrink: 0,
  } as const;

  return (
    <div>
      <label htmlFor={id} style={{ display: "block", fontSize: 11, fontWeight: 700, letterSpacing: "0.08em", textTransform: "uppercase", color: "var(--ci-text-dim)", marginBottom: 10 }}>
        {t("isolation.location.title")}
      </label>
      <div style={{ padding: 14, background: "var(--ci-surface-hi)", borderRadius: 14, display: "grid", gap: 12 }}>
        <div style={{ fontSize: 12, color: "var(--ci-text-dim)", lineHeight: 1.6 }}>{t("isolation.location.description")}</div>
        <div style={{ display: "flex", gap: 8 }}>
          <input
            id={id}
            dir="ltr"
            value={location}
            placeholder={t("isolation.location.automatic")}
            onChange={(e) => patchSettings({ worktreeLocation: e.target.value })}
            style={{
              flex: 1,
              minWidth: 0,
              boxSizing: "border-box",
              border: "1px solid var(--ci-border)",
              background: "var(--ci-surface)",
              color: "var(--ci-text)",
              borderRadius: 8,
              padding: "6px 10px",
              fontSize: 12,
            }}
          />
          <button type="button" onClick={() => { void browse(); }} style={buttonStyle}>{t("isolation.location.browse")}</button>
          {location && (
            <button type="button" onClick={() => patchSettings({ worktreeLocation: "" })} style={buttonStyle}>
              {t("isolation.location.reset")}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
