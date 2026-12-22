import { Component, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import { useAppI18n } from "../i18n";
import { type ClaudeSession } from "../store/sessionStore";
import { useWorkbenchStore } from "../store/workbenchStore";
import { ExplorerPane } from "./explore/ExplorerPane";
import { SearchPane } from "./explore/SearchPane";
import { EditorSplitHost } from "./editor/EditorSplitHost";

class ExploreErrorBoundary extends Component<{ children: ReactNode }, { error: string | null }> {
  state = { error: null };

  static getDerivedStateFromError(error: unknown) {
    return {
      error: error instanceof Error ? error.stack ?? error.message : String(error),
    };
  }

  componentDidCatch(error: unknown) {
    console.error("[explore-mode] render crash", error);
    window.dispatchEvent(new CustomEvent("explore-boundary-error", {
      detail: {
        message: error instanceof Error ? error.message : String(error),
        stack: error instanceof Error ? error.stack ?? null : null,
      },
    }));
  }

  render() {
    if (this.state.error) {
      return (
        <div style={{
          width: "100%",
          height: "100%",
          padding: 16,
          boxSizing: "border-box",
          overflow: "auto",
          background: "var(--ci-surface)",
          color: "var(--ci-deleted-text)",
          fontSize: 12,
          lineHeight: 1.7,
          whiteSpace: "pre-wrap",
          fontFamily: "'JetBrains Mono', 'Fira Code', monospace",
        }}>
          {this.state.error}
        </div>
      );
    }

    return this.props.children;
  }
}

function EmptyEditorState({ message }: { message: string }) {
  return (
    <div style={{
      width: "100%",
      height: "100%",
      display: "flex",
      alignItems: "center",
      justifyContent: "center",
      padding: 24,
    }}>
      <div style={{
        maxWidth: 280,
        padding: "22px 24px",
        borderRadius: 18,
        border: "1px solid var(--ci-toolbar-border)",
        background: "var(--ci-surface)",
        color: "var(--ci-text-dim)",
        fontSize: 12,
        textAlign: "center",
        lineHeight: 1.7,
      }}>
        {message}
      </div>
    </div>
  );
}

/// Esc 在这里表示取消搜索框、菜单或拖拽，不应冒泡到全局处理而离开当前视图。
function keepEscapeLocal(event: ReactKeyboardEvent) {
  if (event.key === "Escape") event.stopPropagation();
}

export function ExploreSidebar({
  session,
  onRefreshDiff,
}: {
  session: ClaudeSession | null;
  onRefreshDiff: (sessionId?: string | null, options?: { reloadExplorer?: boolean }) => void;
}) {
  const { t } = useAppI18n();
  const explorerView = useWorkbenchStore((s) => s.explorerView);
  return (
    <ExploreErrorBoundary>
      <div onKeyDown={keepEscapeLocal} style={{
        width: "100%",
        height: "100%",
        minHeight: 0,
        background: "transparent",
        borderInlineEnd: "1px solid var(--ci-toolbar-border)",
      }}>
        {!session
          ? <EmptyEditorState message={t("explorer.enterExplorer")} />
          : explorerView === "search"
          ? <SearchPane key={session.id} sessionId={session.id} />
          : <ExplorerPane key={session.id} session={session} onRefreshDiff={onRefreshDiff} />}
      </div>
    </ExploreErrorBoundary>
  );
}

export function ExploreEditor({
  session,
  onRefreshDiff,
}: {
  session: ClaudeSession | null;
  onRefreshDiff: (sessionId?: string | null, options?: { reloadExplorer?: boolean }) => void;
}) {
  return (
    <ExploreErrorBoundary>
      <div onKeyDown={keepEscapeLocal} style={{
        width: "100%",
        height: "100%",
        minHeight: 0,
        display: "flex",
        flexDirection: "column",
        background: "transparent",
      }}>
        <EditorSplitHost session={session} onRefreshDiff={onRefreshDiff} />
      </div>
    </ExploreErrorBoundary>
  );
}
