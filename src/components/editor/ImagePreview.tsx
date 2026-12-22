import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useAppI18n } from "../../i18n";
import { describeFileError } from "../../services/fileErrors";

const IMAGE_EXTENSION = /\.(png|jpe?g|gif|webp|bmp|ico|avif)$/i;

export function isPreviewableImage(path: string) {
  return IMAGE_EXTENSION.test(path);
}

/// 图片数据只存在于组件状态里，标签切走即释放。
export function ImagePreview({ sessionId, path, version }: { sessionId: string; path: string; version: string | null }) {
  const { t } = useAppI18n();
  const [source, setSource] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [size, setSize] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    invoke<string>("read_session_image", { sessionId, relativePath: path })
      .then((data) => {
        if (!cancelled) setSource(data);
      })
      .catch((reason) => {
        if (!cancelled) setError(describeFileError(reason));
      });
    return () => {
      cancelled = true;
    };
  }, [sessionId, path, version]);

  return (
    <div style={{ width: "100%", height: "100%", minHeight: 0, display: "flex", flexDirection: "column", alignItems: "center", justifyContent: "center", gap: 10, padding: 20, boxSizing: "border-box", overflow: "hidden", color: "var(--ci-text-dim)", fontSize: 11 }}>
      {error ?? (source ? (
        <>
          <img
            src={source}
            alt={path}
            onLoad={(event) => setSize(`${event.currentTarget.naturalWidth} × ${event.currentTarget.naturalHeight}`)}
            onError={() => setError(t("editor.imageUnreadable"))}
            style={{ maxWidth: "100%", minHeight: 0, objectFit: "contain", background: "repeating-conic-gradient(var(--ci-btn-ghost-bg) 0% 25%, transparent 0% 50%) 50% / 16px 16px" }}
          />
          {size && <span>{size}</span>}
        </>
      ) : t("session.loadingFile"))}
    </div>
  );
}
