import { useSessionStore } from "../store/sessionStore";
import { useSettingsStore, type RunnerProfile, type RunnerType } from "../store/settingsStore";

/// Saves runner options and applies them to existing sessions of that runner.
/// Each session carries a copy of its runner options, so changing only the settings
/// would leave old sessions launching with the previous path or key.
export function saveRunnerProfile(type: RunnerType, patch: Partial<RunnerProfile>) {
  useSettingsStore.getState().patchRunnerProfile(type, patch);
  useSessionStore.setState((state) => ({
    sessions: state.sessions.map((session) =>
      session.runner.type === type ? { ...session, runner: { ...session.runner, ...patch } } : session
    ),
  }));
}
