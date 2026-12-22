import { useEffect, useState, type ReactNode } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Settings as SettingsIcon, Square, X } from "lucide-react";
import { useAppI18n } from "../i18n";
import { IS_MACOS } from "../services/platform";
import { useSettingsStore } from "../store/settingsStore";
import { TrafficLights } from "./TrafficLights";

/** Tracks the maximized state and exposes it to CSS as data-maximized on the root. */
function useMaximized(): boolean {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    const win = getCurrentWindow();
    const sync = () => {
      win.isMaximized().then(setMaximized).catch(() => {});
    };
    sync();
    const unlisten = win.onResized(sync);
    return () => {
      void unlisten.then((stop) => stop()).catch(() => {});
    };
  }, []);

  useEffect(() => {
    document.documentElement.toggleAttribute("data-maximized", maximized);
  }, [maximized]);

  return maximized;
}

function CaptionButton({
  label,
  danger = false,
  onClick,
  children,
}: {
  label: string;
  danger?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      className={danger ? "ci-caption-button ci-caption-close" : "ci-caption-button"}
      aria-label={label}
      title={label}
      onClick={onClick}
    >
      {children}
    </button>
  );
}

export function TitleBar() {
  const { t } = useAppI18n();
  const maximized = useMaximized();
  const settingsOpen = useSettingsStore((s) => s.settingsOpen);
  const openSettings = useSettingsStore((s) => s.openSettings);
  const closeSettings = useSettingsStore((s) => s.closeSettings);

  // close() raises the same close request as Alt+F4, so the backend decides what it means.
  const close = () => { void getCurrentWindow().close().catch(() => {}); };
  const minimize = () => { void getCurrentWindow().minimize().catch(() => {}); };
  const toggleMaximize = () => { void getCurrentWindow().toggleMaximize().catch(() => {}); };

  return (
    <header className="ci-titlebar" data-tauri-drag-region>
      {IS_MACOS && (
        <div className="ci-titlebar-lights">
          <TrafficLights onClose={close} onMinimize={minimize} onMaximize={toggleMaximize} />
        </div>
      )}
      <span className="ci-titlebar-name" data-tauri-drag-region>Code Bar</span>
      <button
        type="button"
        className="ci-caption-button"
        aria-label={t("titleBar.settings")}
        aria-pressed={settingsOpen}
        title={t("titleBar.settings")}
        onClick={() => (settingsOpen ? closeSettings() : openSettings())}
      >
        <SettingsIcon size={15} strokeWidth={1.8} aria-hidden />
      </button>
      {!IS_MACOS && (
        <>
          <CaptionButton label={t("trafficLights.minimize")} onClick={minimize}>
            <Minus size={15} strokeWidth={1.5} aria-hidden />
          </CaptionButton>
          <CaptionButton
            label={maximized ? t("trafficLights.restore") : t("trafficLights.maximize")}
            onClick={toggleMaximize}
          >
            {maximized
              ? <Copy size={13} strokeWidth={1.5} aria-hidden style={{ transform: "scaleX(-1)" }} />
              : <Square size={12} strokeWidth={1.5} aria-hidden />}
          </CaptionButton>
          <CaptionButton label={t("trafficLights.close")} danger onClick={close}>
            <X size={16} strokeWidth={1.5} aria-hidden />
          </CaptionButton>
        </>
      )}
    </header>
  );
}
