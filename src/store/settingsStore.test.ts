import { describe, expect, it } from "vitest";
import {
  getRunnerExtraArgs,
  normalizeThemeMode,
  normalizeWidgetPanelVisibility,
  parseCliArgs,
  useSettingsStore,
} from "./settingsStore";

describe("parseCliArgs", () => {
  it.each([
    [undefined, []],
    ["  ", []],
    ["--model opus  --verbose", ["--model", "opus", "--verbose"]],
    ['--add-dir "C:\\My Files\\repo" -x', ["--add-dir", "C:\\My Files\\repo", "-x"]],
    ["--name='a b'c", ["--name=a bc"]],
    ['--empty ""', ["--empty", ""]],
    ['say \\"hi\\"', ["say", '"hi"']],
  ])("splits %j", (text, expected) => {
    expect(parseCliArgs(text)).toEqual(expected);
  });
});

describe("saved settings", () => {
  it("replaces glass where the effect does not exist", () => {
    expect(normalizeThemeMode("glass", false)).toBe("light");
    expect(normalizeThemeMode("liquid", false)).toBe("light");
    expect(normalizeThemeMode("glass", true)).toBe("glass");
    expect(normalizeThemeMode("dark", false)).toBe("dark");
  });

  it("carries show/hide choices over from the old widget canvas", () => {
    const canvas = { cellSize: 12, items: [{ type: "terminal", visible: false }, { type: "usage", visible: true }] };
    expect(normalizeWidgetPanelVisibility(undefined, canvas)).toEqual({ terminal: false, usage: true });
    expect(normalizeWidgetPanelVisibility(undefined, { items: "broken" })).toEqual({ terminal: true, usage: true });
    expect(normalizeWidgetPanelVisibility(undefined)).toEqual({ terminal: true, usage: true });
    expect(normalizeWidgetPanelVisibility({ terminal: true, usage: false }, canvas)).toEqual({ terminal: true, usage: false });
  });

  it("drops the old canvas and keeps everything else when merging", () => {
    const { merge } = useSettingsStore.persist.getOptions();
    const merged = merge!(
      { settings: { ptyFontSize: 15, splitWidgetPanelWidth: 400, splitWidgetCanvas: { items: [] } } },
      useSettingsStore.getState()
    );
    expect(merged.settings).toMatchObject({ ptyFontSize: 15, splitWidgetPanelWidth: 400, widgetPanelTab: "usage" });
    expect(merged.settings).not.toHaveProperty("splitWidgetCanvas");
  });
});

describe("patchRunnerProfile", () => {
  it("edits the inactive runner without switching to it", () => {
    useSettingsStore.getState().patchRunnerProfile("codex", { cliArgs: "--search" });
    expect(useSettingsStore.getState().settings.runner.type).toBe("claude-code");
    expect(getRunnerExtraArgs(useSettingsStore.getState().getRunnerConfigForType("codex"))).toEqual(["--search"]);
  });

  it("clears a value on the current runner", () => {
    const { patchRunnerProfile, getRunnerConfigForType } = useSettingsStore.getState();
    patchRunnerProfile("claude-code", { apiKeyOverride: "old", cliPath: "/bin/claude" });
    patchRunnerProfile("claude-code", { apiKeyOverride: "" });
    expect(getRunnerConfigForType("claude-code")).toMatchObject({ apiKeyOverride: "", cliPath: "/bin/claude" });
    expect(useSettingsStore.getState().settings.runner.apiKeyOverride).toBe("");
  });
});
