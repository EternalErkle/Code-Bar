import { useEffect, useState, type CSSProperties, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { PanelRightClose, PanelRightOpen, Plus, X } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { useAppI18n } from "../i18n";
import { PtyTerminal } from "./PtyTerminal";
import { useVisibleSessionId } from "./SessionDetailDock";
import { UsageWidgetCard } from "./UsageWidgetCard";
import { PaneSplitter } from "./ui/PaneSplitter";
import { handleTabListKeyDown } from "./ui/tabKeys";
import { useSessionStore } from "../store/sessionStore";
import { useSettingsStore, isGlassTheme, type WidgetPanelTab } from "../store/settingsStore";
import { useWidgetTerminalStore } from "../store/widgetTerminalStore";

const IS_WINDOWS = navigator.userAgent.toLowerCase().includes("windows");
const TERMINAL_ARGS = IS_WINDOWS ? [] : ["-i"];

let userShell: Promise<string> | null = null;

/// Asks the backend for the login shell once, when the first terminal opens.
function resolveUserShell() {
  const fallback = IS_WINDOWS ? "cmd.exe" : "/bin/sh";
  userShell ??= invoke<string>("resolve_user_shell")
    .then((value) => value?.trim() || fallback)
    .catch(() => fallback);
  return userShell;
}

const iconButtonStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  justifyContent: "center",
  width: 24,
  height: 24,
  borderRadius: 6,
  background: "none",
  border: "none",
  color: "var(--ci-text-muted)",
  cursor: "pointer",
  padding: 0,
  flexShrink: 0,
};

function tabStyle(active: boolean): CSSProperties {
  return {
    background: active ? "var(--ci-accent-bg)" : "transparent",
    border: "none",
    borderRadius: 6,
    color: active ? "var(--ci-accent)" : "var(--ci-text-muted)",
    cursor: "pointer",
    fontSize: 11,
    fontWeight: 600,
    padding: "4px 8px",
    whiteSpace: "nowrap",
  };
}

function PanelMessage({ children, action }: { children: ReactNode; action?: ReactNode }) {
  return (
    <div style={{
      height: "100%",
      display: "flex",
      flexDirection: "column",
      alignItems: "center",
      justifyContent: "center",
      gap: 12,
      padding: 20,
      boxSizing: "border-box",
      color: "var(--ci-text-muted)",
      fontSize: 12,
      lineHeight: 1.6,
      textAlign: "center",
    }}>
      {children}
      {action}
    </div>
  );
}

/// Terminals of every session stay mounted here and only the current one is shown, so a
/// running command survives switching sessions. Unmounting a terminal stops its shell.
function TerminalPane({ shown }: { shown: boolean }) {
  const { t } = useAppI18n();
  const sessionId = useVisibleSessionId();
  const workdirs = useSessionStore(
    useShallow((s) => Object.fromEntries(s.sessions.map((session) => [session.id, session.worktreePath ?? session.workdir])))
  );
  const bySessionId = useWidgetTerminalStore((s) => s.bySessionId);
  const { openTerminal, selectTerminal, closeTerminal, retainSessions, closeAll } = useWidgetTerminalStore.getState();
  const current = sessionId ? bySessionId[sessionId] : undefined;
  const hasTerminals = Object.values(bySessionId).some((entry) => entry.terminals.length > 0);
  const [shell, setShell] = useState<string | null>(null);

  useEffect(() => {
    if (!hasTerminals) return;
    let cancelled = false;
    void resolveUserShell().then((value) => {
      if (!cancelled) setShell(value);
    });
    return () => { cancelled = true; };
  }, [hasTerminals]);

  useEffect(() => retainSessions(Object.keys(workdirs)), [retainSessions, workdirs]);

  // Hiding the terminal tab in Settings unmounts this pane and stops the shells with it.
  useEffect(() => closeAll, [closeAll]);

  return (
    <div style={{ height: "100%", display: "flex", flexDirection: "column", minHeight: 0 }}>
      {sessionId && current && current.terminals.length > 0 && (
        <div style={{ display: "flex", alignItems: "center", gap: 4, padding: "4px 6px", flexShrink: 0, borderBottom: "1px solid var(--ci-toolbar-border)" }}>
          <div
            role="tablist"
            aria-label={t("split.terminalList")}
            onKeyDown={handleTabListKeyDown}
            style={{ display: "flex", gap: 2, flex: 1, minWidth: 0, overflowX: "auto", scrollbarWidth: "none" }}
          >
            {current.terminals.map((terminal) => {
              const active = terminal.id === current.activeId;
              const title = t("split.terminalTab", { number: terminal.number });
              return (
                <div key={terminal.id} role="presentation" style={{ display: "inline-flex", alignItems: "center", flexShrink: 0 }}>
                  <button
                    role="tab"
                    id={`${terminal.id}-tab`}
                    aria-selected={active}
                    aria-controls={`${terminal.id}-panel`}
                    tabIndex={active ? 0 : -1}
                    onClick={() => selectTerminal(sessionId, terminal.id)}
                    style={tabStyle(active)}
                  >
                    {title}
                  </button>
                  <button
                    onClick={() => closeTerminal(sessionId, terminal.id)}
                    aria-label={t("editor.closeTab", { title })}
                    title={t("editor.closeTab", { title })}
                    style={{ ...iconButtonStyle, width: 18, height: 18 }}
                  >
                    <X size={12} />
                  </button>
                </div>
              );
            })}
          </div>
          <button
            onClick={() => openTerminal(sessionId)}
            aria-label={t("split.newTerminalTab")}
            title={t("split.newTerminalTab")}
            style={iconButtonStyle}
          >
            <Plus size={14} />
          </button>
        </div>
      )}

      <div style={{ position: "relative", flex: 1, minHeight: 0 }}>
        {shell && Object.entries(bySessionId).flatMap(([ownerId, entry]) =>
          entry.terminals.map((terminal) => {
            const visible = ownerId === sessionId && terminal.id === entry.activeId;
            const workdir = workdirs[ownerId];
            if (!workdir) return null;
            return (
              <div
                key={terminal.id}
                role="tabpanel"
                id={`${terminal.id}-panel`}
                aria-labelledby={`${terminal.id}-tab`}
                style={{ position: "absolute", inset: 0, visibility: visible ? "inherit" : "hidden" }}
              >
                <PtyTerminal
                  sessionId={terminal.id}
                  command={shell}
                  args={TERMINAL_ARGS}
                  workdir={workdir}
                  active={visible && shown}
                  enableWindowsCtrlCv
                />
              </div>
            );
          })
        )}

        {!sessionId ? (
          <PanelMessage>{t("split.terminalUnavailable")}</PanelMessage>
        ) : !current?.terminals.length && (
          <PanelMessage
            action={
              <button
                onClick={() => openTerminal(sessionId)}
                style={{
                  padding: "6px 12px",
                  borderRadius: 8,
                  border: "1px solid var(--ci-accent-bdr)",
                  background: "var(--ci-accent-bg)",
                  color: "var(--ci-accent)",
                  fontSize: 12,
                  fontWeight: 600,
                  cursor: "pointer",
                }}
              >
                {t("split.openTerminal")}
              </button>
            }
          >
            {t("split.terminalEmpty")}
          </PanelMessage>
        )}
      </div>
    </div>
  );
}

/// Right side panel with one tab per widget. While collapsed it stays mounted but hidden,
/// because its terminals would otherwise be stopped.
export function SplitWidgetPanel() {
  const { t } = useAppI18n();
  const patchSettings = useSettingsStore((s) => s.patchSettings);
  const width = useSettingsStore((s) => s.settings.splitWidgetPanelWidth);
  const collapsed = useSettingsStore((s) => s.settings.splitWidgetPanelCollapsed);
  const selectedTab = useSettingsStore((s) => s.settings.widgetPanelTab);
  const visibility = useSettingsStore((s) => s.settings.widgetPanelVisibility);
  const isGlass = useSettingsStore((s) => isGlassTheme(s.settings.theme));

  const allTabs: { id: WidgetPanelTab; label: string }[] = [
    { id: "terminal", label: t("split.terminal") },
    { id: "usage", label: t("split.usage") },
  ];
  const tabs = allTabs.filter((tab) => visibility[tab.id]);
  const activeTab = tabs.find((tab) => tab.id === selectedTab)?.id ?? tabs[0]?.id;

  return (
    <>
      {collapsed ? (
        <div style={{ width: 34, flexShrink: 0, borderInlineStart: "1px solid var(--ci-toolbar-border)", display: "flex", justifyContent: "center", paddingTop: 8, boxSizing: "border-box" }}>
          <button
            onClick={() => patchSettings({ splitWidgetPanelCollapsed: false })}
            aria-label={t("app.split.expandWidgets")}
            aria-expanded={false}
            title={t("app.split.expandWidgets")}
            style={iconButtonStyle}
          >
            <PanelRightOpen size={16} />
          </button>
        </div>
      ) : (
        <PaneSplitter
          label={t("app.split.resizeWidgets")}
          value={width}
          min={220}
          max={720}
          pane="end"
          onChange={(next) => patchSettings({ splitWidgetPanelWidth: next })}
        />
      )}

      <aside
        aria-label={t("split.panel")}
        style={{
          width,
          flexShrink: 0,
          minHeight: 0,
          display: collapsed ? "none" : "flex",
          flexDirection: "column",
          background: isGlass ? "var(--ci-toolbar-bg)" : "transparent",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: 6, padding: "6px 8px", flexShrink: 0, borderBottom: "1px solid var(--ci-toolbar-border)" }}>
          <div role="tablist" aria-label={t("split.panel")} onKeyDown={handleTabListKeyDown} style={{ display: "flex", gap: 4, flex: 1, minWidth: 0 }}>
            {tabs.map((tab) => (
              <button
                key={tab.id}
                role="tab"
                id={`widget-tab-${tab.id}`}
                aria-selected={tab.id === activeTab}
                aria-controls={`widget-panel-${tab.id}`}
                tabIndex={tab.id === activeTab ? 0 : -1}
                onClick={() => patchSettings({ widgetPanelTab: tab.id })}
                style={tabStyle(tab.id === activeTab)}
              >
                {tab.label}
              </button>
            ))}
          </div>
          <button
            onClick={() => patchSettings({ splitWidgetPanelCollapsed: true })}
            aria-label={t("split.collapse")}
            aria-expanded
            title={t("split.collapse")}
            style={iconButtonStyle}
          >
            <PanelRightClose size={16} />
          </button>
        </div>

        {tabs.length === 0 && <PanelMessage>{t("split.allWidgetsHidden")}</PanelMessage>}
        {tabs.map((tab) => {
          const shown = tab.id === activeTab;
          return (
            <div
              key={tab.id}
              role="tabpanel"
              id={`widget-panel-${tab.id}`}
              aria-labelledby={`widget-tab-${tab.id}`}
              style={{ flex: 1, minHeight: 0, display: shown ? "block" : "none" }}
            >
              {tab.id === "terminal"
                ? <TerminalPane shown={shown && !collapsed} />
                : <UsageWidgetCard active={shown && !collapsed} />}
            </div>
          );
        })}
      </aside>
    </>
  );
}
