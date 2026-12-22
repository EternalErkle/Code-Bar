import { useId } from "react";
import { useAppI18n } from "../../i18n";
import { useSettingsStore } from "../../store/settingsStore";
import { descriptionStyle, SettingsSection } from "./controls";

export function TerminalFontSettings() {
  const { t } = useAppI18n();
  const inputId = useId();
  const fontSize = useSettingsStore((s) => s.settings.ptyFontSize);
  const patchSettings = useSettingsStore((s) => s.patchSettings);

  return (
    <SettingsSection title={t("settings.sections.terminal")}>
      <div style={{ padding: "10px 0", display: "grid", gap: 10 }}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
          <div>
            <label htmlFor={inputId} style={{ fontSize: 13, fontWeight: 600, color: "var(--ci-text)" }}>{t("settings.terminal.fontSize")}</label>
            <div style={descriptionStyle}>{t("settings.terminal.fontSizeDescription")}</div>
          </div>
          <output htmlFor={inputId} style={{ fontSize: 12, fontWeight: 700, color: "var(--ci-text)" }}>{fontSize}px</output>
        </div>
        <input
          id={inputId}
          type="range"
          min={8}
          max={24}
          step={1}
          value={fontSize}
          onChange={(event) => patchSettings({ ptyFontSize: Number(event.currentTarget.value) })}
          style={{ width: "100%" }}
        />
        <div
          aria-label={t("settings.terminal.preview")}
          dir="ltr"
          style={{
            borderRadius: 8,
            background: "#0a0a0c",
            padding: "12px 14px",
            fontFamily: "'JetBrains Mono', 'Fira Code', 'Cascadia Code', monospace",
            fontSize,
            lineHeight: 1.4,
            color: "#e2e8f0",
            whiteSpace: "pre-wrap",
            wordBreak: "break-word",
          }}
        >
          {t("settings.terminal.previewText")}
        </div>
      </div>
    </SettingsSection>
  );
}
