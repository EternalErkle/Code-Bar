import { useAppI18n } from "../../i18n";
import { AUTO_SUSPEND_MINUTES, normalizeAutoSuspendMinutes, useSettingsStore } from "../../store/settingsStore";
import { ChoiceGroup, descriptionStyle, SettingsSection } from "./controls";

export function AutoSuspendSettings() {
  const { t } = useAppI18n();
  const minutes = useSettingsStore((s) => s.settings.autoSuspendMinutes);
  const patchSettings = useSettingsStore((s) => s.patchSettings);

  return (
    <SettingsSection title={t("settings.autoSuspend.title")}>
      <ChoiceGroup
        label={t("settings.autoSuspend.title")}
        value={String(minutes)}
        options={AUTO_SUSPEND_MINUTES.map((value) => ({
          value: String(value),
          label: value === 0 ? t("settings.autoSuspend.never") : t("settings.autoSuspend.minutes", { minutes: value }),
        }))}
        onChange={(value) => patchSettings({ autoSuspendMinutes: normalizeAutoSuspendMinutes(Number(value)) })}
      />
      <p style={descriptionStyle}>{t("settings.autoSuspend.description")}</p>
    </SettingsSection>
  );
}
