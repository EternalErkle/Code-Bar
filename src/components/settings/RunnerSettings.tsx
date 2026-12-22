import { useEffect, useState } from "react";
import { useAppI18n } from "../../i18n";
import { checkRunnerAvailability, getRunnerCliCommand } from "../../services/runnerCommands";
import { saveRunnerProfile } from "../../services/runnerProfiles";
import { RUNNER_LABELS, useSettingsStore, type RunnerType } from "../../store/settingsStore";
import { descriptionStyle, SettingsSection, TextRow } from "./controls";

export function isValidBaseUrl(value: string): boolean {
  if (!value) return true;
  try {
    return ["http:", "https:"].includes(new URL(value).protocol);
  } catch {
    return false;
  }
}

function RunnerSection({ type }: { type: RunnerType }) {
  const { t } = useAppI18n();
  const profile = useSettingsStore((s) => s.settings.runnerProfiles[type]);
  const command = getRunnerCliCommand({ type, cliPath: profile.cliPath });
  const [found, setFound] = useState<boolean | null>(null);

  useEffect(() => {
    let cancelled = false;
    setFound(null);
    checkRunnerAvailability(command)
      .then((ok) => { if (!cancelled) setFound(ok); })
      .catch(() => {});
    return () => { cancelled = true; };
  }, [command]);

  return (
    <SettingsSection title={RUNNER_LABELS[type]}>
      <TextRow
        label={t("settings.runners.cliPath")}
        description={t("settings.runners.cliPathHint", { command: getRunnerCliCommand({ type }) })}
        value={profile.cliPath ?? ""}
        onSave={(cliPath) => saveRunnerProfile(type, { cliPath })}
        status={
          <span role="status" style={{ fontSize: 12, fontWeight: 600, color: found ? "var(--ci-green-dark)" : "var(--ci-red)" }}>
            {found === null ? "" : found ? t("settings.runners.cliFound") : t("settings.runners.cliMissing")}
          </span>
        }
      />
      <TextRow
        label={t("settings.runners.extraArgs")}
        description={t("settings.runners.extraArgsHint")}
        value={profile.cliArgs ?? ""}
        onSave={(cliArgs) => saveRunnerProfile(type, { cliArgs })}
      />
      <TextRow
        label={t("settings.runners.baseUrl")}
        description={t("settings.runners.baseUrlHint")}
        value={profile.apiBaseUrl ?? ""}
        placeholder="https://"
        validate={(value) => (isValidBaseUrl(value) ? null : t("settings.runners.baseUrlInvalid"))}
        onSave={(apiBaseUrl) => saveRunnerProfile(type, { apiBaseUrl })}
      />
      {profile.apiKeyOverride && (
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, padding: "10px 0" }}>
          <span style={{ ...descriptionStyle, marginTop: 0 }}>{t("settings.runners.keyStored")}</span>
          <button
            type="button"
            onClick={() => saveRunnerProfile(type, { apiKeyOverride: "" })}
            style={{ padding: "6px 12px", borderRadius: 8, border: "1px solid var(--ci-red)", background: "none", color: "var(--ci-red)", fontSize: 12, fontWeight: 600, cursor: "pointer", flexShrink: 0 }}
          >
            {t("settings.runners.keyClear")}
          </button>
        </div>
      )}
    </SettingsSection>
  );
}

export function RunnerSettings() {
  const { t } = useAppI18n();
  return (
    <>
      <p style={descriptionStyle}>{t("settings.runners.description")}</p>
      <RunnerSection type="claude-code" />
      <RunnerSection type="codex" />
    </>
  );
}
