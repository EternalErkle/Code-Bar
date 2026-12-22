import { beforeEach, expect, it, vi } from "vitest";

beforeEach(() => {
  vi.resetModules();
  const saved = new Map<string, string>();
  vi.stubGlobal("window", {
    localStorage: {
      getItem: (key: string) => saved.get(key) ?? null,
      setItem: (key: string, value: string) => void saved.set(key, value),
      removeItem: (key: string) => void saved.delete(key),
    },
    addEventListener: () => {},
  });
});

async function setup() {
  const { projectRepos, useWorkspaceStore } = await import("../store/workspaceStore");
  const { useSessionStore } = await import("../store/sessionStore");
  const lifecycle = await import("./sessionLifecycle");
  const id = useWorkspaceStore.getState().addWorkspace("C:\\a\\app");
  useWorkspaceStore.getState().addRepo(id, "C:\\b\\app");
  const project = () => useWorkspaceStore.getState().workspaces.find((item) => item.id === id)!;
  const addSession = (sessionId: string, repoPath?: string) =>
    useSessionStore.getState().addSession({
      id: sessionId, workspaceId: id, workdir: `C:\\wt\\${sessionId}`, runner: { type: "claude-code" },
      branchName: "ci/login-fix", repoPath,
    } as Parameters<ReturnType<typeof useSessionStore.getState>["addSession"]>[0]);
  return { ...lifecycle, id, project, repos: () => projectRepos(project()), addSession, useSessionStore, useWorkspaceStore };
}

it("keeps repositories unique and refuses to remove one with sessions or the last one", async () => {
  const { id, repos, addSession, removeProjectRepo, useSessionStore, useWorkspaceStore } = await setup();
  useWorkspaceStore.getState().addRepo(id, "c:/B/app/");
  expect(repos()).toEqual(["C:\\a\\app", "C:\\b\\app"]);

  // Sessions saved by older versions name no repository and belong to the main one.
  addSession("1");
  expect(removeProjectRepo(id, "C:\\a\\app")).toBe(false);
  addSession("2", "C:\\b\\app");
  expect(removeProjectRepo(id, "C:\\b\\app")).toBe(false);

  useSessionStore.getState().removeSession("1");
  expect(removeProjectRepo(id, "C:\\a\\app")).toBe(true);
  expect(repos()).toEqual(["C:\\b\\app"]);
  useSessionStore.getState().removeSession("2");
  removeProjectRepo(id, "C:\\b\\app");
  expect(repos()).toEqual(["C:\\b\\app"]);
});

it("creates sessions in the chosen repository and tells the backend about every one", async () => {
  const { project, createSession, repoInputs, toRecoveryBinding, useSessionStore } = await setup();
  const { id } = await createSession({ workspace: project(), name: "", choice: { isolation: "shared" }, repoPath: "C:\\b\\app" });
  const session = useSessionStore.getState().sessions.find((item) => item.id === id)!;
  expect(session).toMatchObject({ workdir: "C:\\b\\app", repoPath: "C:\\b\\app" });
  expect(toRecoveryBinding(session).repoPath).toBe("C:\\b\\app");
  expect(repoInputs([project()]).map((input) => input.workspacePath)).toEqual(["C:\\a\\app", "C:\\b\\app"]);
});

it("does not merge a recovered session into one of another repository", async () => {
  const { addSession, useSessionStore } = await setup();
  addSession("1", "C:\\a\\app");
  const [existing] = useSessionStore.getState().sessions;
  useSessionStore.getState().mergeRecoveredSessions([{ ...existing, name: "Other", repoPath: "C:\\b\\app" }]);
  expect(useSessionStore.getState().sessions).toHaveLength(1);
  expect(useSessionStore.getState().sessions[0].name).not.toBe("Other");
});
