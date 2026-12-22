import { expect, it } from "vitest";
import { contextStateOf, useProjectStore } from "./projectStore";

const session = { id: "1", workspaceId: "p", status: "running" as const };
const state = () => contextStateOf(session, useProjectStore.getState());

it("marks a running session stale only after the project changed", () => {
  const { setApplied, setVersion } = useProjectStore.getState();
  expect(state()).toBe("current");
  setApplied("p", "1", { version: "a", error: null });
  expect(state()).toBe("current");
  setVersion("p", "b");
  expect(state()).toBe("stale");
  expect(contextStateOf({ ...session, status: "done" }, useProjectStore.getState())).toBe("current");

  setApplied("p", "1", { version: "b", error: null });
  expect(state()).toBe("current");
  setApplied("p", "1", { version: "", error: { code: "io", detail: "" } });
  expect(state()).toBe("notApplied");
  expect(useProjectStore.getState().versions.p).toBe("b");
});
