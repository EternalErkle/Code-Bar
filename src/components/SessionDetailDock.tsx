import {
  createContext,
  useContext,
  useLayoutEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useAppI18n } from "../i18n";
import { SessionDetail } from "./SessionDetail";
import { resetWorkbenchMode } from "../services/workbenchCommands";
import { useSessionStore } from "../store/sessionStore";
import { useWorkspaceStore } from "../store/workspaceStore";

const SessionDetailContainerContext = createContext<HTMLDivElement | null>(null);

function handleWindowDragPointerDown(event: ReactPointerEvent<HTMLElement>) {
  if (!("__TAURI_INTERNALS__" in window) || event.button !== 0) return;
  const target = event.target;
  if (target instanceof Element && target.closest("button, input, textarea, select, option, label, a[href], [role='button'], [contenteditable='true'], [data-no-window-drag='true']")) {
    return;
  }
  void getCurrentWindow().startDragging().catch(() => {});
}

/// The open session, if it belongs to the workspace on screen.
export function useVisibleSessionId() {
  const activeWorkspaceId = useWorkspaceStore((s) => s.activeWorkspaceId);
  return useSessionStore((s) => {
    const session = s.sessions.find((item) => item.id === s.expandedSessionId);
    return session?.workspaceId === activeWorkspaceId ? session.id : null;
  });
}

/// Renders SessionDetail into a container that outlives the center pane. Opening the
/// explorer or source control unmounts SplitDetailHost, and the runner terminals must
/// stay mounted through that: unmounting one stops its CLI.
export function SessionDetailProvider({ children, emptyState }: { children: ReactNode; emptyState?: ReactNode }) {
  const visibleSessionId = useVisibleSessionId();
  const [container] = useState(() => {
    const element = document.createElement("div");
    element.style.cssText = "width:100%;height:100%;min-height:0";
    return element;
  });

  return (
    <SessionDetailContainerContext.Provider value={container}>
      {children}
      {createPortal(
        <SessionDetail
          mode="embedded"
          showPanelHeader={false}
          emptyState={emptyState}
          openSessionId={visibleSessionId}
        />,
        container
      )}
    </SessionDetailContainerContext.Provider>
  );
}

export function SplitDetailHost() {
  const { t } = useAppI18n();
  const container = useContext(SessionDetailContainerContext);
  const hostRef = useRef<HTMLDivElement | null>(null);
  const visibleSessionId = useVisibleSessionId();
  const sessionName = useSessionStore((s) => s.sessions.find((item) => item.id === visibleSessionId)?.name);
  const hasExpandedSession = useSessionStore((s) => !!s.expandedSessionId);
  const setExpandedSession = useSessionStore((s) => s.setExpandedSession);

  useLayoutEffect(() => {
    const host = hostRef.current;
    if (!host || !container) return;
    host.appendChild(container);
    return () => {
      if (container.parentElement === host) host.removeChild(container);
    };
  }, [container]);

  return (
    <div style={{
      position: "relative",
      width: "100%",
      height: "100%",
      minHeight: 0,
      overflow: "hidden",
      display: "flex",
      flexDirection: "column",
      background: "transparent",
    }}>
      <div
        data-tauri-drag-region
        onPointerDown={handleWindowDragPointerDown}
        style={{
          display: "flex",
          alignItems: "center",
          gap: 8,
          padding: "8px 10px 6px",
          background: "transparent",
          flexShrink: 0,
          cursor: "grab",
          userSelect: "none",
          WebkitUserSelect: "none",
        }}
      >
        <div style={{ minWidth: 0, flex: 1 }}>
          <div style={{ fontSize: 10, color: "var(--ci-text-dim)", fontWeight: 700, letterSpacing: "0.06em", textTransform: "uppercase" }}>
            {t("split.detailTitleSession")}
          </div>
          {sessionName && (
            <div style={{
              marginTop: 2,
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              fontSize: 11,
              fontWeight: 600,
              color: "var(--ci-text-muted)",
            }}>
              {sessionName}
            </div>
          )}
        </div>
        {hasExpandedSession && (
          <button
            onClick={() => {
              setExpandedSession(null);
              resetWorkbenchMode();
            }}
            style={{
              background: "none",
              border: "none",
              color: "var(--ci-text-muted)",
              cursor: "pointer",
              fontSize: 11,
              fontWeight: 600,
              padding: "4px 2px",
              flexShrink: 0,
            }}
          >
            {t("split.collapse")}
          </button>
        )}
      </div>

      <div ref={hostRef} style={{ flex: 1, minHeight: 0, position: "relative" }} />
    </div>
  );
}
