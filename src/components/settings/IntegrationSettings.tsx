import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useAppI18n } from "../../i18n";
import { SettingsSection, ToggleRow } from "./controls";
import { IntegrationHealth } from "./IntegrationHealth";

export function IntegrationSettings() {
  const { t } = useAppI18n();
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    const status = await invoke<{ enabled: boolean }>("get_notifications_and_hooks_status");
    setEnabled(status.enabled);
  }, []);

  useEffect(() => {
    refresh().catch((reason) => setError(String(reason)));
  }, [refresh]);

  const handleChange = async (next: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await invoke<string>("set_notifications_and_hooks_enabled", { enabled: next });
    } catch (reason) {
      setError(String(reason));
    } finally {
      await refresh().catch(() => {});
      setBusy(false);
    }
  };

  return (
    <div>
      <SettingsSection title={t("common.notification")}>
        <ToggleRow
          label={t("common.notification")}
          value={enabled ?? false}
          disabled={busy || enabled === null}
          onChange={(next) => void handleChange(next)}
        />
        {error && <div role="alert" style={{ paddingBottom: 10, fontSize: 12, color: "var(--ci-red)" }}>{error}</div>}
      </SettingsSection>
      <IntegrationHealth enabled={enabled ?? undefined} />
    </div>
  );
}
