import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { formatDate, formatTime, useAppI18n } from "../../i18n";
import { RUNNER_LABELS, type RunnerType } from "../../store/settingsStore";

interface ProviderStatus {
  provider: RunnerType;
  config_path: string | null;
  listener_address: string | null;
  last_event_at_ms: number | null;
  issues: { code: string; detail: string | null }[];
}

interface IntegrationStatus {
  enabled: boolean;
  providers: ProviderStatus[];
}

const rowStyle = { display: "flex", gap: 8, fontSize: 12, lineHeight: 1.5 } as const;

/// `enabled` 是上方开关的当前值，变化时重新读取状态。
export function IntegrationHealth({ enabled }: { enabled?: boolean }) {
  const { t, locale } = useAppI18n();
  const [status, setStatus] = useState<IntegrationStatus | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(async () => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    try {
      setStatus(await invoke<IntegrationStatus>("get_notifications_and_hooks_status"));
    } catch (err) {
      setError(String(err));
    }
  }, []);

  useEffect(() => {
    setError("");
    void refresh();
  }, [enabled, refresh]);

  const repair = async () => {
    setBusy(true);
    setError("");
    try {
      await invoke("set_notifications_and_hooks_enabled", { enabled: true });
    } catch (err) {
      setError(String(err));
    }
    await refresh();
    setBusy(false);
  };

  if (!status) return null;

  const formatEvent = (ms: number) => {
    const date = new Date(ms);
    return `${formatDate(date, locale)} ${formatTime(date, locale)}`;
  };

  return (
    <div style={{ marginTop: 10, padding: 14, background: "var(--ci-surface-hi)", borderRadius: 14, display: "grid", gap: 14 }}>
      {status.providers.map((provider) => (
        <div key={provider.provider} style={{ display: "grid", gap: 4 }}>
          <div style={{ fontSize: 13, fontWeight: 600, color: "var(--ci-text)" }}>
            {RUNNER_LABELS[provider.provider]}
          </div>
          {([
            ["configPath", provider.config_path ?? t("common.none")],
            ["listener", provider.listener_address ?? t("settings.integrations.notListening")],
            ["lastEvent", provider.last_event_at_ms ? formatEvent(provider.last_event_at_ms) : t("settings.integrations.noEvents")],
          ] as const).map(([key, value]) => (
            <div key={key} style={rowStyle}>
              <span style={{ color: "var(--ci-text-dim)", flexShrink: 0 }}>{t(`settings.integrations.${key}`)}</span>
              <bdi style={{ color: "var(--ci-text-muted)", overflowWrap: "anywhere" }}>{value}</bdi>
            </div>
          ))}
          {provider.issues.map((issue) => (
            <div key={issue.code} style={{ fontSize: 12, lineHeight: 1.5, color: "var(--ci-red)", overflowWrap: "anywhere" }}>
              {t(`settings.integrations.issues.${issue.code}`)}
              {issue.detail && <div style={{ fontSize: 11, color: "var(--ci-text-dim)" }}>{issue.detail}</div>}
            </div>
          ))}
          {status.enabled && provider.issues.length === 0 && (
            <div style={{ fontSize: 12, color: "var(--ci-text-muted)" }}>{t("settings.integrations.healthy")}</div>
          )}
        </div>
      ))}

      {error && (
        <div role="alert" style={{ fontSize: 12, color: "var(--ci-red)", whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
          {error}
        </div>
      )}

      {status.enabled && (
        <button
          onClick={() => void repair()}
          disabled={busy}
          style={{
            justifySelf: "start",
            border: "1px solid var(--ci-border)",
            background: "var(--ci-surface)",
            color: "var(--ci-text)",
            borderRadius: 999,
            padding: "6px 12px",
            fontSize: 12,
            cursor: busy ? "default" : "pointer",
          }}
        >
          {busy ? t("common.processing") : t("settings.integrations.repair")}
        </button>
      )}
    </div>
  );
}
