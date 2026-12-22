import { useEffect, useRef } from "react";
import { MergeView } from "@codemirror/merge";
import { EditorState } from "@codemirror/state";
import { EditorView, lineNumbers } from "@codemirror/view";
import { BASE_THEME, useEditorTheme } from "./editorTheme";

/// 左侧磁盘版本，右侧草稿，均为只读。
export default function DiskCompareSurface({ disk, draft }: { disk: string; draft: string }) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const theme = useEditorTheme();

  useEffect(() => {
    const parent = hostRef.current;
    if (!parent) return;
    const extensions = [
      lineNumbers(),
      EditorView.lineWrapping,
      BASE_THEME,
      theme,
      EditorState.lineSeparator.of("\n"),
      EditorState.readOnly.of(true),
      EditorView.editable.of(false),
    ];
    const view = new MergeView({
      a: { doc: disk, extensions },
      b: { doc: draft, extensions },
      collapseUnchanged: {},
      parent,
    });
    return () => view.destroy();
  }, [disk, draft, theme]);

  return <div ref={hostRef} dir="ltr" style={{ flex: 1, minHeight: 0, overflow: "auto", background: "var(--ci-code-bg)" }} />;
}
