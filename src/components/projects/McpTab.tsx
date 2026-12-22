import { useEffect, useState } from "react";
import { useAppI18n } from "../../i18n";
import { listMcpServers, toProjectError, type McpServer, type ProjectError } from "../../services/projectContext";
import { RUNNER_LABELS, type RunnerType } from "../../store/settingsStore";
import { useWorkspaceStore } from "../../store/workspaceStore";
import { ChoiceGroup, descriptionStyle } from "../settings/controls";
import { ProjectErrorText, rowStyle, type ProjectTabProps } from "./parts";

const RUNNERS = Object.keys(RUNNER_LABELS) as RunnerType[];

export function McpTab({ project, reload }: ProjectTabProps) {
  const { t } = useAppI18n();
  const [servers, setServers] = useState<McpServer[] | null>(null);
  const [error, setError] = useState<ProjectError | null>(null);
  const selected = project.mcpServers;

  useEffect(() => {
    let cancelled = false;
    listMcpServers(project.id)
      .then((found) => { if (!cancelled) setServers(found); })
      .catch((e) => { if (!cancelled) setError(toProjectError(e)); });
    return () => { cancelled = true; };
  }, [project.id]);

  const select = (mcpServers: string[] | undefined) => {
    useWorkspaceStore.getState().updateWorkspace(project.id, { mcpServers });
    void reload();
  };

  if (error) return <ProjectErrorText error={error} />;
  if (!servers) return <p role="status" style={descriptionStyle}>{t("projects.loading")}</p>;

  const connectorSelected = servers.some((server) => server.sources.includes("connector") && selected?.includes(server.id));

  return (
    <div>
      <p style={{ ...descriptionStyle, margin: 0 }}>{t("projects.mcp.description")}</p>
      <ChoiceGroup
        label={t("projects.mcp.label")}
        value={selected ? "selected" : "all"}
        options={[
          { value: "all", label: t("projects.mcp.all") },
          { value: "selected", label: t("projects.mcp.selected") },
        ]}
        // Starts from what runs today, so switching alone turns nothing off.
        onChange={(mode) => select(mode === "all" ? undefined : servers.filter((server) => server.controllable).map((server) => server.id))}
      />
      {servers.length === 0 && <p style={descriptionStyle}>{t("projects.mcp.empty")}</p>}
      {RUNNERS.map((runner) => {
        const own = servers.filter((server) => server.runner === runner);
        return own.length > 0 && (
          <fieldset key={runner} style={{ border: "none", margin: "8px 0 0", padding: 0, minWidth: 0 }}>
            <legend style={{ padding: 0, fontSize: 12, fontWeight: 700, color: "var(--ci-text)" }}>{RUNNER_LABELS[runner]}</legend>
            {own.map((server) => {
              const adjustable = !!selected && server.controllable;
              return (
                <label key={server.id} style={{ ...rowStyle, cursor: adjustable ? "pointer" : "default" }}>
                  <input
                    type="checkbox"
                    checked={!selected || !server.controllable || selected.includes(server.id)}
                    disabled={!adjustable}
                    onChange={(event) => select(event.currentTarget.checked
                      ? [...(selected ?? []), server.id]
                      : (selected ?? []).filter((id) => id !== server.id))}
                  />
                  <span dir="ltr" style={{ flex: 1, minWidth: 0, fontSize: 13, color: "var(--ci-text)", overflowWrap: "anywhere" }}>
                    {server.name}
                  </span>
                  <span style={{ ...descriptionStyle, marginTop: 0 }}>
                    {[
                      ...server.sources.map((source) => t(`projects.mcp.source.${source}`)),
                      ...(server.controllable ? [] : [t("projects.mcp.uncontrollable")]),
                    ].join(" · ")}
                  </span>
                </label>
              );
            })}
          </fieldset>
        );
      })}
      {selected && (
        <ul style={{ ...descriptionStyle, margin: "12px 0 0", paddingInlineStart: 18 }}>
          <li>{t("projects.mcp.newServers")}</li>
          <li>{t("projects.mcp.unknownServers")}</li>
          {connectorSelected && <li>{t("projects.mcp.connectorsPartial")}</li>}
        </ul>
      )}
    </div>
  );
}
