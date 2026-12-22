import { type LocaleSetting, useAppI18n } from "../../i18n";
import { useSettingsStore } from "../../store/settingsStore";
import { ChoiceGroup, descriptionStyle, SettingsSection } from "./controls";

export function LanguageSettings() {
  const { t } = useAppI18n();
  const locale = useSettingsStore((s) => s.settings.locale);
  const patchSettings = useSettingsStore((s) => s.patchSettings);
  const options: { value: LocaleSetting; label: string }[] = [
    { value: "system", label: t("settings.locale.system") },
    { value: "en-US", label: t("settings.locale.enUS") },
    { value: "zh-CN", label: t("settings.locale.zhCN") },
    { value: "ar", label: t("settings.locale.ar") },
  ];

  return (
    <SettingsSection title={t("settings.locale.title")}>
      <div style={{ ...descriptionStyle, marginTop: 8 }}>{t("settings.locale.description")}</div>
      <ChoiceGroup
        label={t("settings.locale.title")}
        value={locale}
        options={options}
        onChange={(next) => patchSettings({ locale: next })}
      />
    </SettingsSection>
  );
}
