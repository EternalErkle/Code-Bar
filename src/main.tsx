import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./index.css";
import { RecoveryScreen, RootErrorBoundary } from "./components/RootErrorBoundary";
import { ensureI18n } from "./i18n/config";
import { resolveEffectiveLocale } from "./i18n/locale";
import { bootstrapPersistState } from "./store/persistStorage";
import { IS_MACOS } from "./services/platform";
import { startEditorServices } from "./services/editorLifecycle";
import { useSessionStore } from "./store/sessionStore";
import { useSettingsStore } from "./store/settingsStore";
import { useWorkspaceStore } from "./store/workspaceStore";

document.documentElement.dataset.platform = IS_MACOS ? "macos" : "other";

// The webview reloads on these keys, which would restart every running session.
window.addEventListener("keydown", (event) => {
  const reload = event.key === "F5" || ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "r");
  if (reload && !import.meta.env.DEV) event.preventDefault();
});

const root = ReactDOM.createRoot(document.getElementById("root") as HTMLElement);

async function main() {
  await bootstrapPersistState();
  // The stores hydrated from localStorage when they were imported, before the merge with
  // the file mirror. Without this the merged state is ignored and then overwritten.
  await useSettingsStore.persist.rehydrate();
  await useWorkspaceStore.persist.rehydrate();
  await useSessionStore.persist.rehydrate();
  const locale = resolveEffectiveLocale(useSettingsStore.getState().settings.locale);
  await ensureI18n(locale);
  startEditorServices();

  root.render(
    <React.StrictMode>
      <RootErrorBoundary>
        <App />
      </RootErrorBoundary>
    </React.StrictMode>
  );
}

main().catch((error: unknown) => {
  console.error(error);
  root.render(<RecoveryScreen error={error} />);
});
