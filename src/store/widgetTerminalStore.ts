import { create } from "zustand";

/// Shells opened in the side panel. They belong to a session and live only as long as
/// the app does, so nothing here is persisted.
export interface WidgetTerminal {
  id: string;
  number: number;
}

export interface SessionTerminals {
  terminals: WidgetTerminal[];
  activeId: string | null;
}

interface WidgetTerminalStore {
  bySessionId: Record<string, SessionTerminals>;
  openTerminal: (sessionId: string) => void;
  selectTerminal: (sessionId: string, terminalId: string) => void;
  closeTerminal: (sessionId: string, terminalId: string) => void;
  /// Drops terminals of sessions that no longer exist. Unmounting them stops their shells.
  retainSessions: (sessionIds: string[]) => void;
  closeAll: () => void;
}

export const useWidgetTerminalStore = create<WidgetTerminalStore>()((set) => ({
  bySessionId: {},

  openTerminal: (sessionId) =>
    set((state) => {
      const terminals = state.bySessionId[sessionId]?.terminals ?? [];
      const number = Math.max(0, ...terminals.map((terminal) => terminal.number)) + 1;
      // The random part keeps a reopened "Terminal 1" from sharing a PTY id with the
      // one that is still shutting down.
      const id = `widget-${sessionId.replace(/[^a-zA-Z0-9_-]/g, "_")}-${number}-${Math.random().toString(36).slice(2, 8)}`;
      return {
        bySessionId: {
          ...state.bySessionId,
          [sessionId]: { terminals: [...terminals, { id, number }], activeId: id },
        },
      };
    }),

  selectTerminal: (sessionId, terminalId) =>
    set((state) => {
      const current = state.bySessionId[sessionId];
      if (!current?.terminals.some((terminal) => terminal.id === terminalId)) return {};
      return { bySessionId: { ...state.bySessionId, [sessionId]: { ...current, activeId: terminalId } } };
    }),

  closeTerminal: (sessionId, terminalId) =>
    set((state) => {
      const current = state.bySessionId[sessionId];
      const index = current?.terminals.findIndex((terminal) => terminal.id === terminalId) ?? -1;
      if (!current || index < 0) return {};
      const terminals = current.terminals.filter((terminal) => terminal.id !== terminalId);
      const activeId = current.activeId === terminalId
        ? (terminals[Math.max(0, index - 1)]?.id ?? null)
        : current.activeId;
      return { bySessionId: { ...state.bySessionId, [sessionId]: { terminals, activeId } } };
    }),

  retainSessions: (sessionIds) =>
    set((state) => {
      const live = new Set(sessionIds);
      const entries = Object.entries(state.bySessionId);
      const kept = entries.filter(([sessionId]) => live.has(sessionId));
      return kept.length === entries.length ? {} : { bySessionId: Object.fromEntries(kept) };
    }),

  closeAll: () => set({ bySessionId: {} }),
}));
