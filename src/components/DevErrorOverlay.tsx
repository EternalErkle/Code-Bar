import { useCallback, useEffect, useRef, useState } from "react";
import { useAppI18n } from "../i18n";

const MAX_FRONTEND_ERROR_LOGS = 50;

interface FrontendErrorLog {
  id: number;
  source: "window.error" | "unhandledrejection" | "console.error" | "explore-boundary";
  message: string;
  stack?: string | null;
  detail?: string | null;
}

/// Development only. Kept out of App so that logging an error never rerenders the app,
/// and so that production builds do not patch console.error at all.
export function DevErrorOverlay() {
  const { t } = useAppI18n();
  const [frontendErrorLogs, setFrontendErrorLogs] = useState<FrontendErrorLog[]>([]);
  const frontendErrorIdRef = useRef(1);

  const pushFrontendErrorLog = useCallback((log: Omit<FrontendErrorLog, "id">) => {
    setFrontendErrorLogs((current) => {
      const next = [{ id: frontendErrorIdRef.current++, ...log }, ...current];
      return next.slice(0, MAX_FRONTEND_ERROR_LOGS);
    });
  }, []);

  useEffect(() => {
    const originalConsoleError = console.error;
    console.error = (...args: unknown[]) => {
      pushFrontendErrorLog({
        source: "console.error",
        message: args.map((value) => {
          if (value instanceof Error) return value.message;
          if (typeof value === "string") return value;
          try {
            return JSON.stringify(value, null, 2) ?? String(value);
          } catch {
            // 循环引用等无法序列化的对象不能让日志记录本身抛错
            return String(value);
          }
        }).join(" "),
        stack: args.find((value) => value instanceof Error) instanceof Error ? (args.find((value) => value instanceof Error) as Error).stack ?? null : null,
        detail: null,
      });
      originalConsoleError(...args);
    };

    const handleWindowError = (event: ErrorEvent) => {
      pushFrontendErrorLog({
        source: "window.error",
        message: event.message,
        stack: event.error instanceof Error ? event.error.stack ?? null : null,
        detail: `${event.filename}:${event.lineno}:${event.colno}`,
      });
    };

    const handleUnhandledRejection = (event: PromiseRejectionEvent) => {
      const reason = event.reason;
      pushFrontendErrorLog({
        source: "unhandledrejection",
        message: reason instanceof Error ? reason.message : String(reason),
        stack: reason instanceof Error ? reason.stack ?? null : null,
        detail: null,
      });
    };

    const handleExploreBoundary = (nativeEvent: Event) => {
      const customEvent = nativeEvent as CustomEvent<{ message: string; stack?: string | null }>;
      pushFrontendErrorLog({
        source: "explore-boundary",
        message: customEvent.detail?.message ?? t("notifications.unknownError"),
        stack: customEvent.detail?.stack ?? null,
        detail: null,
      });
    };

    window.addEventListener("error", handleWindowError);
    window.addEventListener("unhandledrejection", handleUnhandledRejection);
    window.addEventListener("explore-boundary-error", handleExploreBoundary as EventListener);

    return () => {
      console.error = originalConsoleError;
      window.removeEventListener("error", handleWindowError);
      window.removeEventListener("unhandledrejection", handleUnhandledRejection);
      window.removeEventListener("explore-boundary-error", handleExploreBoundary as EventListener);
    };
  }, [pushFrontendErrorLog]);

  if (frontendErrorLogs.length === 0) return null;

  return (
    <div style={{
      position: "fixed",
      right: 12,
      bottom: 36,
      width: 420,
      maxHeight: 260,
      overflow: "auto",
      zIndex: 9999,
      border: "1px solid var(--ci-toolbar-border)",
      background: "rgba(20,20,24,0.96)",
      color: "var(--ci-text)",
      fontSize: 11,
      lineHeight: 1.5,
      boxShadow: "0 12px 30px rgba(0,0,0,0.28)",
    }}>
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "8px 10px", borderBottom: "1px solid var(--ci-toolbar-border)", position: "sticky", top: 0, background: "rgba(20,20,24,0.98)" }}>
        <span style={{ fontWeight: 700, color: "var(--ci-deleted-text)" }}>{t("app.frontendErrors")}</span>
        <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
          <button
            onClick={() => {
              const content = frontendErrorLogs.map((log) => [
                `[${log.source}] ${log.message}`,
                log.detail ?? "",
                log.stack ?? "",
              ].filter(Boolean).join("\n")).join("\n\n---\n\n");
              void navigator.clipboard.writeText(content).catch(() => {});
            }}
            style={{ background: "none", border: "none", color: "var(--ci-text-dim)", cursor: "pointer", fontSize: 11 }}
          >
            {t("app.copyAll")}
          </button>
          <button
            onClick={() => setFrontendErrorLogs([])}
            style={{ background: "none", border: "none", color: "var(--ci-text-dim)", cursor: "pointer", fontSize: 11 }}
          >
            {t("common.clear")}
          </button>
        </div>
      </div>
      <div style={{ padding: 10, display: "flex", flexDirection: "column", gap: 10 }}>
        {frontendErrorLogs.map((log) => (
          <div key={log.id} style={{ borderBottom: "1px solid rgba(255,255,255,0.06)", paddingBottom: 8 }}>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
              <div style={{ color: "var(--ci-yellow)", fontWeight: 600 }}>{log.source}</div>
              <button
                onClick={() => {
                  const content = [
                    `[${log.source}] ${log.message}`,
                    log.detail ?? "",
                    log.stack ?? "",
                  ].filter(Boolean).join("\n");
                  void navigator.clipboard.writeText(content).catch(() => {});
                }}
                style={{ background: "none", border: "none", color: "var(--ci-text-dim)", cursor: "pointer", fontSize: 10, padding: 0 }}
              >
                {t("common.copy")}
              </button>
            </div>
            <div style={{ marginTop: 4, whiteSpace: "pre-wrap", wordBreak: "break-word" }}>{log.message}</div>
            {log.detail && <div style={{ marginTop: 4, color: "var(--ci-text-dim)", whiteSpace: "pre-wrap" }}>{log.detail}</div>}
            {log.stack && <pre style={{ marginTop: 6, whiteSpace: "pre-wrap", color: "var(--ci-text-dim)", fontSize: 10 }}>{log.stack}</pre>}
          </div>
        ))}
      </div>
    </div>
  );
}
