import { Component, type ReactNode } from "react";
import { getI18n } from "../i18n";

/// Fixed colours on purpose: a crash can happen before the theme is applied.
const BUTTON_STYLE = {
  padding: "8px 16px",
  borderRadius: 8,
  border: "1px solid rgba(255,255,255,0.24)",
  color: "#f2f2f7",
  fontSize: 13,
  fontWeight: 600,
  cursor: "pointer",
};

export function RecoveryScreen({ error }: { error: unknown }) {
  const i18n = getI18n();
  // Startup can fail before the translations are loaded.
  const t = (key: string, fallback: string) => (i18n.isInitialized ? i18n.t(key) : fallback);
  const message = error instanceof Error ? error.message : String(error);
  const details = error instanceof Error ? (error.stack ?? message) : message;

  return (
    <div
      role="alert"
      style={{
        height: "100vh",
        boxSizing: "border-box",
        padding: 32,
        display: "flex",
        flexDirection: "column",
        alignItems: "center",
        justifyContent: "center",
        gap: 16,
        background: "#1c1c1e",
        color: "#f2f2f7",
        textAlign: "center",
      }}
    >
      <h1 style={{ fontSize: 18, fontWeight: 700 }}>
        {t("app.recovery.title", "The interface ran into an error")}
      </h1>
      <p style={{ maxWidth: 460, fontSize: 13, lineHeight: 1.6, color: "rgba(235,235,245,0.75)" }}>
        {t("app.recovery.body", "Reload to continue. Running sessions may have stopped, and linked conversations can be resumed.")}
      </p>
      <pre
        dir="ltr"
        tabIndex={0}
        style={{
          maxWidth: "min(640px, 100%)",
          maxHeight: 180,
          overflow: "auto",
          padding: 12,
          borderRadius: 8,
          background: "#0a0a0c",
          color: "#ff8a80",
          fontSize: 12,
          textAlign: "start",
          whiteSpace: "pre-wrap",
          userSelect: "text",
        }}
      >
        {message}
      </pre>
      <div style={{ display: "flex", gap: 10 }}>
        <button autoFocus onClick={() => window.location.reload()} style={{ ...BUTTON_STYLE, background: "#0a64d6" }}>
          {t("app.recovery.reload", "Reload")}
        </button>
        <button
          onClick={() => void navigator.clipboard.writeText(details).catch(() => {})}
          style={{ ...BUTTON_STYLE, background: "transparent" }}
        >
          {t("app.recovery.copyDetails", "Copy error details")}
        </button>
      </div>
    </div>
  );
}

export class RootErrorBoundary extends Component<{ children: ReactNode }, { failure: { error: unknown } | null }> {
  state: { failure: { error: unknown } | null } = { failure: null };

  static getDerivedStateFromError(error: unknown) {
    return { failure: { error } };
  }

  render() {
    return this.state.failure ? <RecoveryScreen error={this.state.failure.error} /> : this.props.children;
  }
}
