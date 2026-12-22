import { useAppI18n } from "../i18n";
import type { LifecycleError } from "../services/sessionLifecycle";

export function LifecycleErrorText({ error, subject }: { error: LifecycleError; subject?: string }) {
  const { t, i18n } = useAppI18n();
  const key = `isolation.errors.${error.code}`;
  const message = i18n.exists(key) ? t(key) : t("isolation.errors.internal");
  return (
    <div role="alert" style={{ fontSize: 11, color: "var(--ci-deleted-text)", lineHeight: 1.5 }}>
      <div>{subject ? `${subject}: ${message}` : message}</div>
      {error.detail && (
        <div dir="ltr" style={{ fontFamily: "monospace", fontSize: 10, whiteSpace: "pre-wrap", overflowWrap: "anywhere", userSelect: "text" }}>
          {error.detail}
        </div>
      )}
    </div>
  );
}
