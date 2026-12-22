import { create } from "zustand";
import { createJSONStorage, persist } from "zustand/middleware";
import { type LocaleSetting, normalizeLocaleSetting } from "../i18n/locale";
import { mirroredPersistStorage } from "./persistStorage";

export type RunnerType =
  | "claude-code"
  | "codex";

export interface RunnerConfig {
  type: RunnerType;
  cliPath?: string;
  cliArgs?: string;
  apiBaseUrl?: string;
  apiKeyOverride?: string;
}

export type RunnerProfile = Omit<RunnerConfig, "type">;
export type RunnerProfiles = Record<RunnerType, RunnerProfile>;

export type ThemeMode = "light" | "dark" | "glass" | "system";

export function isGlassTheme(theme: ThemeMode): theme is "glass" {
  return theme === "glass";
}

/// The native glass effect only exists on macOS. Elsewhere the theme would leave
/// dark text on a fully transparent window.
export const GLASS_SUPPORTED = typeof navigator !== "undefined" && /Mac OS X|Macintosh/i.test(navigator.userAgent);

export function normalizeThemeMode(theme: string | undefined, glassSupported = GLASS_SUPPORTED): ThemeMode {
  if (theme === "liquid" || theme === "glass") return glassSupported ? "glass" : "light";
  if (theme === "dark" || theme === "system") return theme;
  return "light";
}

export function normalizeSplitPaneSidebarWidth(width: unknown): number {
  if (typeof width !== "number" || !Number.isFinite(width)) return 420;
  return Math.min(560, Math.max(280, Math.round(width)));
}

export function normalizeSplitWidgetPanelWidth(width: unknown): number {
  if (typeof width !== "number" || !Number.isFinite(width)) return 260;
  return Math.min(720, Math.max(220, Math.round(width)));
}

export function normalizePtyFontSize(size: unknown): number {
  if (typeof size !== "number" || !Number.isFinite(size)) return 13;
  return Math.min(24, Math.max(8, Math.round(size)));
}

export type WidgetPanelTab = "terminal" | "usage";
export type WidgetPanelVisibility = Record<WidgetPanelTab, boolean>;

export function normalizeWidgetPanelTab(tab: unknown): WidgetPanelTab {
  return tab === "terminal" ? "terminal" : "usage";
}

/// Older versions stored a free-form canvas of cards. Only its show/hide choices
/// still have a meaning, so they carry over and the coordinates are dropped.
export function normalizeWidgetPanelVisibility(visibility: unknown, legacyCanvas?: unknown): WidgetPanelVisibility {
  if (visibility && typeof visibility === "object") {
    const candidate = visibility as Partial<WidgetPanelVisibility>;
    return { terminal: candidate.terminal !== false, usage: candidate.usage !== false };
  }
  const items = (legacyCanvas as { items?: unknown } | null | undefined)?.items;
  const isVisible = (type: WidgetPanelTab) => {
    if (!Array.isArray(items)) return true;
    const matches = items.filter((item) => item?.type === type);
    return matches.length === 0 || matches.some((item) => item.visible !== false);
  };
  return { terminal: isVisible("terminal"), usage: isVisible("usage") };
}

/// Splits a user-typed argument string the way a shell would for plain words and quotes.
/// Backslashes stay literal so Windows paths survive; only \" is an escape.
export function parseCliArgs(text: string | undefined): string[] {
  const args: string[] = [];
  let current = "";
  let started = false;
  let quote: string | null = null;

  for (let i = 0; i < (text ?? "").length; i += 1) {
    const ch = text![i];
    if (ch === "\\" && text![i + 1] === '"' && quote !== "'") {
      current += '"';
      started = true;
      i += 1;
    } else if (quote) {
      if (ch === quote) quote = null;
      else current += ch;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      started = true;
    } else if (/\s/.test(ch)) {
      if (started) args.push(current);
      current = "";
      started = false;
    } else {
      current += ch;
      started = true;
    }
  }
  if (started) args.push(current);
  return args;
}

export const AUTO_SUSPEND_MINUTES = [0, 15, 30, 60, 120] as const;
export type AutoSuspendMinutes = (typeof AUTO_SUSPEND_MINUTES)[number];

export function normalizeAutoSuspendMinutes(value: unknown): AutoSuspendMinutes {
  return AUTO_SUSPEND_MINUTES.find((minutes) => minutes === value) ?? 30;
}

export interface Settings {
  runner: RunnerConfig;
  runnerProfiles: RunnerProfiles;
  locale: LocaleSetting;
  theme: ThemeMode;
  ptyFontSize: number;
  splitPaneSidebarWidth: number;
  splitWidgetPanelWidth: number;
  splitWidgetPanelCollapsed: boolean;
  /// 新 worktree 的父目录；空字符串表示自动选择
  worktreeLocation: string;
  /** Closing the window hides it instead of quitting. Ignored on macOS, which always hides. */
  keepRunningInTray: boolean;
  /** Minutes before an idle, hidden session is suspended. 0 turns it off. */
  autoSuspendMinutes: AutoSuspendMinutes;
  widgetPanelTab: WidgetPanelTab;
  widgetPanelVisibility: WidgetPanelVisibility;
}

const DEFAULT_RUNNER_PROFILE: RunnerProfile = {
  cliPath: "",
  cliArgs: "",
  apiBaseUrl: "",
  apiKeyOverride: "",
};

const DEFAULT_RUNNER_PROFILES: RunnerProfiles = {
  "claude-code": { ...DEFAULT_RUNNER_PROFILE },
  "codex": { ...DEFAULT_RUNNER_PROFILE },
};

export function sanitizeRunnerConfig(runner: RunnerConfig): RunnerConfig {
  return { ...runner };
}

function normalizeRunnerProfile(profile?: Partial<RunnerProfile>): RunnerProfile {
  return {
    ...DEFAULT_RUNNER_PROFILE,
    ...(profile ?? {}),
  };
}

function extractRunnerProfile(runner: RunnerConfig): RunnerProfile {
  return {
    cliPath: runner.cliPath ?? "",
    cliArgs: runner.cliArgs ?? "",
    apiBaseUrl: runner.apiBaseUrl ?? "",
    apiKeyOverride: runner.apiKeyOverride ?? "",
  };
}

function resolveRunnerConfig(
  type: RunnerType,
  profiles: RunnerProfiles,
  currentRunner?: Partial<RunnerConfig>
): RunnerConfig {
  const profile = normalizeRunnerProfile(profiles[type]);
  return sanitizeRunnerConfig({
    type,
    ...profile,
    ...(currentRunner?.type === type ? extractRunnerProfile({ type, ...profile, ...currentRunner }) : {}),
  });
}

const DEFAULT_SETTINGS: Settings = {
  runner: resolveRunnerConfig("claude-code", DEFAULT_RUNNER_PROFILES),
  runnerProfiles: DEFAULT_RUNNER_PROFILES,
  locale: "system",
  theme: "light",
  ptyFontSize: 13,
  splitPaneSidebarWidth: 420,
  splitWidgetPanelWidth: 260,
  splitWidgetPanelCollapsed: true,
  worktreeLocation: "",
  keepRunningInTray: false,
  autoSuspendMinutes: 30,
  widgetPanelTab: "usage",
  widgetPanelVisibility: { terminal: true, usage: true },
};

export type SettingsPageId = "system" | "appearance" | "runners" | "components";

interface SettingsStore {
  settings: Settings;
  settingsOpen: boolean;
  activeTab: SettingsPageId;

  openSettings: (tab?: SettingsStore["activeTab"]) => void;
  closeSettings: () => void;
  setTab: (tab: SettingsStore["activeTab"]) => void;
  patchRunner: (patch: Partial<RunnerConfig>) => void;
  /// Edits one runner's stored options without making it the current runner.
  patchRunnerProfile: (type: RunnerType, patch: Partial<RunnerProfile>) => void;
  patchSettings: (patch: Partial<Omit<Settings, "runner" | "runnerProfiles">>) => void;
  getRunnerConfigForType: (type: RunnerType) => RunnerConfig;
}

export const useSettingsStore = create<SettingsStore>()(
  persist(
    (set, get) => ({
      settings: DEFAULT_SETTINGS,
      settingsOpen: false,
      activeTab: "system",

      openSettings: (tab = "system") =>
        set({ settingsOpen: true, activeTab: tab }),
      closeSettings: () => set({ settingsOpen: false }),
      setTab: (tab) => set({ activeTab: tab }),

      patchRunner: (patch) =>
        set((s) => {
          const currentRunner = s.settings.runner;
          const nextType = patch.type ?? currentRunner.type;
          const baseRunner = nextType === currentRunner.type
            ? currentRunner
            : resolveRunnerConfig(nextType, s.settings.runnerProfiles);
          const nextRunner = sanitizeRunnerConfig({
            ...baseRunner,
            ...patch,
            type: nextType,
          });
          return {
            settings: {
              ...s.settings,
              runner: nextRunner,
              runnerProfiles: {
                ...s.settings.runnerProfiles,
                [nextType]: extractRunnerProfile(nextRunner),
              },
            },
          };
        }),

      patchRunnerProfile: (type, patch) =>
        set((s) => {
          const profile = { ...extractRunnerProfile(resolveRunnerConfig(type, s.settings.runnerProfiles, s.settings.runner)), ...patch };
          return {
            settings: {
              ...s.settings,
              runner: s.settings.runner.type === type ? { type, ...profile } : s.settings.runner,
              runnerProfiles: { ...s.settings.runnerProfiles, [type]: profile },
            },
          };
        }),

      patchSettings: (patch) =>
        set((s) => ({ settings: { ...s.settings, ...patch } })),

      getRunnerConfigForType: (type) => {
        const { settings } = get();
        return resolveRunnerConfig(type, settings.runnerProfiles, settings.runner);
      },
    }),
    {
      name: "code-bar-settings",
      storage: createJSONStorage(() => mirroredPersistStorage),
      partialize: (s) => ({
        settings: {
          ...s.settings,
        },
      }),
      merge: (persisted: unknown, current) => {
        const p = persisted as Partial<typeof current>;
        const { splitWidgetCanvas: legacyCanvas, ...persistedSettings } = (p.settings ?? {}) as Partial<Settings> & {
          locale?: string;
          theme?: string;
          splitPaneSidebarWidth?: unknown;
          splitWidgetPanelWidth?: unknown;
          splitWidgetPanelCollapsed?: unknown;
          splitWidgetCanvas?: unknown;
          ptyFontSize?: unknown;
        };
        const runnerProfiles: RunnerProfiles = {
          "claude-code": normalizeRunnerProfile(persistedSettings.runnerProfiles?.["claude-code"]),
          "codex": normalizeRunnerProfile(persistedSettings.runnerProfiles?.codex),
        };
        return {
          ...current,
          ...p,
          settings: {
            ...DEFAULT_SETTINGS,
            ...persistedSettings,
            locale: normalizeLocaleSetting(persistedSettings.locale),
            theme: normalizeThemeMode(persistedSettings.theme),
            ptyFontSize: normalizePtyFontSize(persistedSettings.ptyFontSize),
            splitPaneSidebarWidth: normalizeSplitPaneSidebarWidth(persistedSettings.splitPaneSidebarWidth),
            splitWidgetPanelWidth: normalizeSplitWidgetPanelWidth(persistedSettings.splitWidgetPanelWidth),
            splitWidgetPanelCollapsed: persistedSettings.splitWidgetPanelCollapsed === true,
            worktreeLocation: typeof persistedSettings.worktreeLocation === "string" ? persistedSettings.worktreeLocation : "",
            keepRunningInTray: persistedSettings.keepRunningInTray === true,
            autoSuspendMinutes: normalizeAutoSuspendMinutes(persistedSettings.autoSuspendMinutes),
            widgetPanelTab: normalizeWidgetPanelTab(persistedSettings.widgetPanelTab),
            widgetPanelVisibility: normalizeWidgetPanelVisibility(persistedSettings.widgetPanelVisibility, legacyCanvas),
            runnerProfiles,
            runner: resolveRunnerConfig(
              persistedSettings.runner?.type ?? DEFAULT_SETTINGS.runner.type,
              runnerProfiles,
              persistedSettings.runner
            ),
          },
        };
      },
    }
  )
);

/// Extra CLI arguments the user configured for this runner, ready to append at launch.
export function getRunnerExtraArgs(runner: RunnerConfig): string[] {
  return parseCliArgs(runner.cliArgs);
}

export const RUNNER_LABELS: Record<RunnerType, string> = {
  "claude-code": "Claude Code",
  "codex": "OpenAI Codex",
};
