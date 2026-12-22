import { beforeEach, describe, expect, it } from "vitest";
import { useWidgetTerminalStore } from "./widgetTerminalStore";

const store = () => useWidgetTerminalStore.getState();
const numbers = (sessionId: string) => store().bySessionId[sessionId]?.terminals.map((terminal) => terminal.number);

beforeEach(() => store().closeAll());

describe("widget terminals", () => {
  it("keeps each session's terminals separate", () => {
    store().openTerminal("1");
    store().openTerminal("2");
    store().openTerminal("1");
    expect(numbers("1")).toEqual([1, 2]);
    expect(numbers("2")).toEqual([1]);
    expect(store().bySessionId["1"].activeId).toBe(store().bySessionId["1"].terminals[1].id);
  });

  it("selects a neighbour when the active terminal closes", () => {
    store().openTerminal("1");
    store().openTerminal("1");
    const [first, second] = store().bySessionId["1"].terminals;
    store().closeTerminal("1", second.id);
    expect(store().bySessionId["1"].activeId).toBe(first.id);
    store().closeTerminal("1", first.id);
    expect(store().bySessionId["1"]).toEqual({ terminals: [], activeId: null });
  });

  it("drops terminals of removed sessions and leaves the rest untouched", () => {
    store().openTerminal("1");
    store().openTerminal("2");
    const kept = store().bySessionId["2"];
    store().retainSessions(["2", "3"]);
    expect(Object.keys(store().bySessionId)).toEqual(["2"]);
    expect(store().bySessionId["2"]).toBe(kept);
  });
});
