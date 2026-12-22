import { beforeEach, describe, expect, it, vi } from "vitest";

const saved = new Map<string, string>();

function oldSession(id: string) {
  return {
    id, name: `Session ${id}`, workspaceId: "w", workdir: `/repo/${id}`, worktreePath: `/repo/${id}`,
    status: "done", currentTask: "", createdAt: 1, diffFiles: [], output: ["old line"],
    runner: { type: "claude-code", apiKeyOverride: "old-key" }, providerSessionId: `p${id}`,
  };
}

function save(sessions: unknown[]) {
  saved.set("code-bar-sessions", JSON.stringify({
    state: { sessions, activeSessionId: "1", sessionOrderByWorkspace: { w: ["1"] } },
    version: 0,
  }));
}

beforeEach(() => {
  vi.resetModules();
  saved.clear();
  vi.stubGlobal("window", {
    localStorage: {
      getItem: (key: string) => saved.get(key) ?? null,
      setItem: (key: string, value: string) => void saved.set(key, value),
      removeItem: (key: string) => void saved.delete(key),
    },
    addEventListener: () => {},
  });
});

describe("saved sessions", () => {
  it("loads sessions written before the output field was removed", async () => {
    save([oldSession("1")]);
    const { useSessionStore } = await import("./sessionStore");
    expect(useSessionStore.getState().sessions[0]).toMatchObject({ id: "1", providerSessionId: "p1" });
    expect(useSessionStore.getState().worktreeReadyIds.has("1")).toBe(true);
  });

  it("picks up state merged after import once it is rehydrated", async () => {
    save([oldSession("1")]);
    const { useSessionStore } = await import("./sessionStore");
    save([oldSession("1"), oldSession("2")]);
    expect(useSessionStore.getState().sessions).toHaveLength(1);
    await useSessionStore.persist.rehydrate();
    expect(useSessionStore.getState().sessions.map((session) => session.id)).toEqual(["1", "2"]);
  });

  it("keeps the first task apart from later prompts and errors", async () => {
    save([oldSession("1"), { ...oldSession("2"), currentTask: "before the update" }]);
    const { useSessionStore } = await import("./sessionStore");
    const { updateSession } = useSessionStore.getState();
    const session = (id: string) => useSessionStore.getState().sessions.find((item) => item.id === id);
    updateSession("1", { currentTask: "first", status: "running" });
    updateSession("1", { currentTask: "API error", status: "error" });
    updateSession("1", { currentTask: "second", status: "running" });
    expect(session("1")).toMatchObject({ firstTask: "first", currentTask: "second" });
    updateSession("2", { currentTask: "next", status: "running" });
    expect(session("2")?.firstTask).toBe("before the update");
  });

  it("applies runner option changes to existing sessions of that runner", async () => {
    save([oldSession("1"), { ...oldSession("2"), runner: { type: "codex", apiKeyOverride: "keep" } }]);
    const { useSessionStore } = await import("./sessionStore");
    const { saveRunnerProfile } = await import("../services/runnerProfiles");
    saveRunnerProfile("claude-code", { apiKeyOverride: "" });
    expect(useSessionStore.getState().sessions.map((session) => session.runner.apiKeyOverride)).toEqual(["", "keep"]);
    expect(saved.get("code-bar-sessions")).not.toContain("old-key");
  });
});
