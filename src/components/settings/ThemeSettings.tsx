import { useAppI18n } from "../../i18n";
import { GLASS_SUPPORTED, useSettingsStore, type ThemeMode } from "../../store/settingsStore";
import { ChoiceGroup, SettingsSection } from "./controls";

const SWATCHES: Record<ThemeMode, string> = {
  light: "linear-gradient(135deg, #f7f7f9 55%, #007aff 55%)",
  dark: "linear-gradient(135deg, #1c1c1e 55%, #0a84ff 55%)",
  glass: "linear-gradient(135deg, #dce8fa 55%, #2d8cff 55%)",
  system: "linear-gradient(135deg, #f7f7f9 50%, #1c1c1e 50%)",
};

export function ThemeSettings() {
  const { t } = useAppI18n();
  const theme = useSettingsStore((s) => s.settings.theme);
  const patchSettings = useSettingsStore((s) => s.patchSettings);
  const modes: ThemeMode[] = GLASS_SUPPORTED ? ["light", "dark", "glass", "system"] : ["light", "dark", "system"];

  return (
    <SettingsSection title={t("settings.sections.theme")}>
      <ChoiceGroup
        label={t("settings.sections.theme")}
        value={theme}
        options={modes.map((mode) => ({
          value: mode,
          label: t(`settings.themeOptions.${mode}`),
          preview: (
            <span aria-hidden style={{ display: "block", width: 112, height: 56, borderRadius: 5, background: SWATCHES[mode] }} />
          ),
        }))}
        onChange={(next) => patchSettings({ theme: next })}
      />
    </SettingsSection>
  );
}
