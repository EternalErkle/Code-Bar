import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const MINUTE = 60_000;
const NOW = 1_000 * MINUTE;

function session(id: string, patch = {}) {
  return {
    id, name: id, workspaceId: "w", workdir: `/repo/${id}`, status: "waiting", waitingReason: "done",
    currentTask: "", createdAt: 1, diffFiles: [], runner: { type: "claude-code" }, providerSessionId: `p${id}`,
    ...patch,
  };
}

async function setup(sessions: ReturnType<typeof session>[], expandedSessionId: string | null = null) {
  const { useSessionStore } = await import("../store/sessionStore");
  const { useWorkspaceStore } = await import("../store/workspaceStore");
  const { useSettingsStore } = await import("../store/settingsStore");
  useSessionStore.setState({ sessions, expandedSessionId } as never);
  useWorkspaceStore.setState({ activeWorkspaceId: "w" } as never);
  invoke.mockImplementation(async (command: string) =>
    command === "list_idle_sessions" ? sessions.map(({ id }) => ({ sessionId: id, generation: 7 })) : undefined);
  const status = (id: string) => useSessionStore.getState().sessions.find((item) => item.id === id)?.status;
  return { ...(await import("./sessionSuspend")), useSessionStore, useSettingsStore, status };
}

const stopped = () => invoke.mock.calls.filter(([command]) => command === "stop_pty_session").map(([, args]) => args);

beforeEach(() => {
  vi.resetModules();
  invoke.mockReset();
  vi.stubGlobal("window", {
    localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
    addEventListener: () => {},
  });
});

describe("suspending idle sessions", () => {
  it("stops the reported launch and marks the session as suspended", async () => {
    const { suspendIdleSessions, status } = await setup([session("1")]);
    await suspendIdleSessions(NOW);
    expect(invoke).toHaveBeenCalledWith("list_idle_sessions", { minIdleSecs: 1800 });
    expect(stopped()).toEqual([{ sessionId: "1", generation: 7 }]);
    expect(status("1")).toBe("suspended");
  });

  it("suspends sessions that were reopened but never prompted", async () => {
    const reopened = ["idle", "done", "error"].map((status) => session(status, { status, waitingReason: undefined }));
    const { suspendIdleSessions, status } = await setup(reopened);
    await suspendIdleSessions(NOW);
    expect(reopened.map(({ id }) => status(id))).toEqual(["suspended", "suspended", "suspended"]);
  });

  it("leaves sessions that cannot be resumed safely", async () => {
    const { suspendIdleSessions } = await setup([
      session("running", { status: "running" }),
      session("question", { waitingReason: "permission" }),
      session("unbound", { providerSessionId: undefined }),
      session("new", { status: "idle", providerSessionId: undefined }),
    ]);
    await suspendIdleSessions(NOW);
    expect(stopped()).toEqual([]);
  });

  it("counts the time since the session was last on screen", async () => {
    const { suspendIdleSessions, useSessionStore, status } = await setup([session("1")], "1");
    await suspendIdleSessions(NOW);
    expect(status("1")).toBe("waiting");
    useSessionStore.setState({ expandedSessionId: null });
    await suspendIdleSessions(NOW + 29 * MINUTE);
    expect(status("1")).toBe("waiting");
    await suspendIdleSessions(NOW + 30 * MINUTE);
    expect(status("1")).toBe("suspended");
  });

  it("does nothing when turned off", async () => {
    const { suspendIdleSessions, useSettingsStore } = await setup([session("1")]);
    useSettingsStore.getState().patchSettings({ autoSuspendMinutes: 0 });
    await suspendIdleSessions(NOW);
    expect(invoke).not.toHaveBeenCalled();
  });
});
