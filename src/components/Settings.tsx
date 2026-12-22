import { useEffect, useRef, type ComponentType } from "react";
import { X } from "lucide-react";
import { useAppI18n } from "../i18n";
import { useSettingsStore, isGlassTheme, type SettingsPageId } from "../store/settingsStore";
import { handleTabListKeyDown } from "./ui/tabKeys";
import { IntegrationSettings } from "./settings/IntegrationSettings";
import { LanguageSettings } from "./settings/LanguageSettings";
import { AutoSuspendSettings } from "./settings/AutoSuspendSettings";
import { RunnerSettings } from "./settings/RunnerSettings";
import { SidePanelSettings } from "./settings/SidePanelSettings";
import { TerminalFontSettings } from "./settings/TerminalFontSettings";
import { WindowSettings } from "./settings/WindowSettings";
import { WorktreeLocationSetting } from "./settings/WorktreeLocationSetting";
import { ThemeSettings } from "./settings/ThemeSettings";

/// Page id → sections, in display order. To add settings, put a component in ./settings
/// (built from ./settings/controls) and list it here. A new page also needs an id in
/// SettingsPageId and a `settings.tabs.<id>` label.
const PAGES: Record<SettingsPageId, ComponentType[]> = {
  system: [LanguageSettings, IntegrationSettings, WindowSettings, WorktreeLocationSetting],
  appearance: [ThemeSettings, TerminalFontSettings],
  runners: [RunnerSettings, AutoSuspendSettings],
  components: [SidePanelSettings],
};
const PAGE_IDS = Object.keys(PAGES) as SettingsPageId[];

export default function Settings() {
  const { t } = useAppI18n();
  const closeSettings = useSettingsStore((s) => s.closeSettings);
  const activePage = useSettingsStore((s) => s.activeTab);
  const setPage = useSettingsStore((s) => s.setTab);
  const isGlass = useSettingsStore((s) => isGlassTheme(s.settings.theme));
  const tabListRef = useRef<HTMLDivElement | null>(null);

  // The workbench behind is hidden while Settings is open, so focus has to move here
  // and go back to the opener afterwards.
  useEffect(() => {
    const opener = document.activeElement;
    tabListRef.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.focus();
    return () => {
      requestAnimationFrame(() => {
        if (opener instanceof HTMLElement) opener.focus();
      });
    };
  }, []);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="settings-title"
      style={{
        position: "absolute",
        inset: 0,
        zIndex: 50,
        display: "flex",
        flexDirection: "column",
        background: isGlass ? "transparent" : "var(--ci-overlay-bg)",
      }}
    >
      <header
        data-tauri-drag-region
        style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "14px 18px 8px", flexShrink: 0, cursor: "grab" }}
      >
        <h1 id="settings-title" style={{ fontSize: 18, fontWeight: 700, color: "var(--ci-text)" }}>{t("settings.title")}</h1>
        <button
          onClick={closeSettings}
          aria-label={t("common.close")}
          title={t("common.close")}
          style={{
            width: 28,
            height: 28,
            borderRadius: 8,
            background: "var(--ci-close-bg)",
            border: "1px solid var(--ci-close-border)",
            color: "var(--ci-text)",
            cursor: "pointer",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          <X size={14} />
        </button>
      </header>

      <div
        ref={tabListRef}
        role="tablist"
        aria-label={t("settings.title")}
        onKeyDown={handleTabListKeyDown}
        style={{ display: "flex", flexWrap: "wrap", gap: 18, padding: "0 18px", flexShrink: 0, borderBottom: "1px solid var(--ci-toolbar-border)" }}
      >
        {PAGE_IDS.map((id) => {
          const active = id === activePage;
          return (
            <button
              key={id}
              role="tab"
              id={`settings-tab-${id}`}
              aria-selected={active}
              aria-controls="settings-page"
              tabIndex={active ? 0 : -1}
              onClick={() => setPage(id)}
              style={{
                padding: "10px 2px",
                marginBottom: -1,
                background: "none",
                border: "none",
                borderBottom: `2px solid ${active ? "var(--ci-accent)" : "transparent"}`,
                color: active ? "var(--ci-text)" : "var(--ci-text-muted)",
                fontSize: 13,
                fontWeight: 600,
                cursor: "pointer",
              }}
            >
              {t(`settings.tabs.${id}`)}
            </button>
          );
        })}
      </div>

      <div
        role="tabpanel"
        id="settings-page"
        aria-labelledby={`settings-tab-${activePage}`}
        style={{ flex: 1, minHeight: 0, overflowY: "auto", padding: 18 }}
      >
        <div style={{ maxWidth: 680, display: "flex", flexDirection: "column", gap: 22 }}>
          {PAGES[activePage].map((Section, index) => <Section key={index} />)}
        </div>
      </div>
    </div>
  );
}
