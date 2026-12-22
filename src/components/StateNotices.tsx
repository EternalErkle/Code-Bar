import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useAppI18n } from "../i18n";

interface StateNotice {
  key: string;
  path: string;
}

/// Tells the user when a damaged state file was set aside.
export function StateNotices() {
  const { t } = useAppI18n();
  const [notices, setNotices] = useState<StateNotice[]>([]);

  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    const collect = () => {
      invoke<StateNotice[]>("take_state_notices")
        .then((next) => { if (next.length > 0) setNotices((current) => [...current, ...next]); })
        .catch(() => {});
    };
    collect();
    // Some files are only read later, when a session is created or recovered.
    window.addEventListener("focus", collect);
    return () => window.removeEventListener("focus", collect);
  }, []);

  if (notices.length === 0) return null;

  return (
    <div
      role="alert"
      style={{
        marginBottom: 8,
        padding: "8px 10px",
        borderRadius: 8,
        background: "var(--ci-yellow-bg)",
        border: "1px solid var(--ci-yellow-bdr)",
        color: "var(--ci-text)",
        fontSize: 11,
        lineHeight: 1.5,
      }}
    >
      <div style={{ fontWeight: 600 }}>{t("isolation.stateDamaged")}</div>
      {notices.map((notice) => (
        <div key={notice.path} dir="ltr" style={{ fontFamily: "monospace", fontSize: 10, overflowWrap: "anywhere", userSelect: "text" }}>
          {notice.path}
        </div>
      ))}
      <button
        type="button"
        onClick={() => setNotices([])}
        style={{ marginTop: 4, padding: 0, background: "none", border: "none", color: "var(--ci-accent)", fontSize: 11, fontWeight: 600, cursor: "pointer" }}
      >
        {t("common.close")}
      </button>
    </div>
  );
}
