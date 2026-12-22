import { useAppI18n } from "../../i18n";
import { useSettingsStore } from "../../store/settingsStore";
import { SettingsSection, ToggleRow } from "./controls";

export function SidePanelSettings() {
  const { t } = useAppI18n();
  const visibility = useSettingsStore((s) => s.settings.widgetPanelVisibility);
  const patchSettings = useSettingsStore((s) => s.patchSettings);

  return (
    <SettingsSection title={t("split.panel")}>
      {(["terminal", "usage"] as const).map((tab) => (
        <ToggleRow
          key={tab}
          label={t(`settings.components.${tab}.label`)}
          description={t(`settings.components.${tab}.description`)}
          value={visibility[tab]}
          onChange={(visible) => patchSettings({ widgetPanelVisibility: { ...visibility, [tab]: visible } })}
        />
      ))}
    </SettingsSection>
  );
}
