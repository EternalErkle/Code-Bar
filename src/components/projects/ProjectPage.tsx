import { useCallback, useEffect, useRef, useState, type ComponentType } from "react";
import { X } from "lucide-react";
import { useAppI18n } from "../../i18n";
import { loadProjectContext, toProjectError, type ProjectContext, type ProjectError } from "../../services/projectContext";
import { useWorkspaceStore } from "../../store/workspaceStore";
import { handleTabListKeyDown } from "../ui/tabKeys";
import { HistoryTab, InstructionsTab, KnowledgeTab, MemoryTab } from "./ContextTabs";
import { McpTab } from "./McpTab";
import { RepositoriesTab } from "./RepositoriesTab";
import { ProjectErrorText, type ProjectTabProps } from "./parts";

/// Tab id → content, in display order. The label is `projects.tabs.<id>`.
const TABS = {
  instructions: InstructionsTab,
  knowledge: KnowledgeTab,
  memory: MemoryTab,
  mcp: McpTab,
  repositories: RepositoriesTab,
  history: HistoryTab,
} satisfies Record<string, ComponentType<ProjectTabProps>>;
type TabId = keyof typeof TABS;
const TAB_IDS = Object.keys(TABS) as TabId[];

export function ProjectPage({ projectId, onClose }: { projectId: string; onClose: () => void }) {
  const { t } = useAppI18n();
  const project = useWorkspaceStore((s) => s.workspaces.find((item) => item.id === projectId));
  const dialogRef = useRef<HTMLDialogElement>(null);
  const pendingSave = useRef<(() => Promise<boolean>) | null>(null);
  const [tab, setTab] = useState<TabId>("instructions");
  const [context, setContext] = useState<ProjectContext | null>(null);
  const [error, setError] = useState<ProjectError | null>(null);

  const reload = useCallback(async () => {
    try {
      setContext(await loadProjectContext(projectId));
      setError(null);
    } catch (e) {
      setError(toProjectError(e));
    }
  }, [projectId]);

  useEffect(() => { void reload(); }, [reload]);
  useEffect(() => {
    if (dialogRef.current && !dialogRef.current.open) dialogRef.current.showModal();
  }, []);

  /// Leaving an edit saves it. If that fails the edit stays open with its error.
  const leave = async (next: () => void) => {
    if (pendingSave.current && !(await pendingSave.current())) return;
    next();
  };

  if (!project) return null;
  const Tab = TABS[tab];

  return (
    <dialog
      ref={dialogRef}
      className="ci-dialog"
      aria-labelledby="project-page-title"
      onCancel={(event) => {
        event.preventDefault();
        void leave(onClose);
      }}
      onClose={onClose}
      style={{ width: "min(820px, calc(100vw - 32px))", height: "min(640px, calc(100vh - 32px))", maxWidth: "none", maxHeight: "none", padding: 0, overflow: "hidden" }}
    >
      <div style={{ display: "flex", flexDirection: "column", height: "100%" }}>
        <header style={{ display: "flex", alignItems: "center", gap: 12, padding: "14px 18px 6px" }}>
          <h2 id="project-page-title" dir="auto" style={{ flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            {project.name}
          </h2>
          <button
            type="button"
            onClick={() => { void leave(onClose); }}
            aria-label={t("common.close")}
            title={t("common.close")}
            style={{ display: "flex", padding: 6, borderRadius: 8, border: "1px solid var(--ci-close-border)", background: "var(--ci-close-bg)", color: "var(--ci-text)", cursor: "pointer" }}
          >
            <X size={14} />
          </button>
        </header>
        <div
          role="tablist"
          aria-labelledby="project-page-title"
          onKeyDown={handleTabListKeyDown}
          style={{ display: "flex", flexWrap: "wrap", gap: 16, padding: "0 18px", borderBottom: "1px solid var(--ci-toolbar-border)" }}
        >
          {TAB_IDS.map((id) => (
            <button
              key={id}
              type="button"
              role="tab"
              id={`project-tab-${id}`}
              aria-selected={id === tab}
              aria-controls="project-tab-panel"
              tabIndex={id === tab ? 0 : -1}
              onClick={() => { void leave(() => setTab(id)); }}
              style={{
                padding: "9px 2px",
                marginBottom: -1,
                background: "none",
                border: "none",
                borderBottom: `2px solid ${id === tab ? "var(--ci-accent)" : "transparent"}`,
                color: id === tab ? "var(--ci-text)" : "var(--ci-text-muted)",
                fontSize: 12.5,
                fontWeight: 600,
                cursor: "pointer",
              }}
            >
              {t(`projects.tabs.${id}`)}
            </button>
          ))}
        </div>
        <div
          role="tabpanel"
          id="project-tab-panel"
          aria-labelledby={`project-tab-${tab}`}
          style={{ flex: 1, minHeight: 0, overflowY: "auto", display: "flex", flexDirection: "column", gap: 10, padding: 18 }}
        >
          {error && <ProjectErrorText error={error} />}
          {context
            ? <Tab project={project} context={context} reload={reload} pendingSave={pendingSave} />
            : !error && <p role="status" style={{ fontSize: 12, color: "var(--ci-text-muted)" }}>{t("projects.loading")}</p>}
        </div>
        {context && (
          <footer dir="ltr" title={context.folder} style={{ padding: "8px 18px", fontSize: 11, color: "var(--ci-text-dim)", borderTop: "1px solid var(--ci-toolbar-border)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", userSelect: "text" }}>
            {context.folder}
          </footer>
        )}
      </div>
    </dialog>
  );
}
