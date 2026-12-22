import { useEffect, useLayoutEffect, useRef } from "react";
import { basicSetup } from "codemirror";
import { indentWithTab } from "@codemirror/commands";
import { Annotation, Compartment, EditorSelection, EditorState, Transaction, type Extension } from "@codemirror/state";
import { EditorView, keymap } from "@codemirror/view";
import type { EditorReveal } from "../../store/editorStore";
import { getEditorSnapshot, registerLiveEditor } from "./editorStateCache";
import { BASE_THEME, useEditorTheme } from "./editorTheme";
import { languageLoaderFor } from "./languages";

/// 超过这个长度不做语法解析，输入延迟比颜色更重要
const MAX_HIGHLIGHT_CHARS = 1_000_000;

const External = Annotation.define<boolean>();

// 恢复的编辑器状态沿用创建时的 compartment，所以它们必须是模块级单例
const languageSlot = new Compartment();
const themeSlot = new Compartment();
const readOnlySlot = new Compartment();

/// 编辑器状态会跨组件实例复用，回调不能被它闭包住，只能从视图上现查
const changeHandlers = new WeakMap<EditorView, (value: string) => void>();

const BASE_EXTENSIONS: Extension = [
  basicSetup,
  keymap.of([indentWithTab]),
  EditorView.lineWrapping,
  BASE_THEME,
  // 只按 \n 分行：混合换行的文件里 \r 作为普通字符保留，保存时原样写回
  EditorState.lineSeparator.of("\n"),
  EditorView.clipboardInputFilter.of((text) => text.replace(/\r\n?/g, "\n")),
  EditorView.updateListener.of((update) => {
    if (!update.docChanged || update.transactions.some((transaction) => transaction.annotation(External))) return;
    changeHandlers.get(update.view)?.(update.state.doc.toString());
  }),
];

function readOnlyExtension(readOnly: boolean): Extension {
  return readOnly ? [EditorState.readOnly.of(true), EditorView.editable.of(false), EditorView.contentAttributes.of({ tabindex: "0" })] : [];
}

/// 外部内容更新：只替换首尾之间不同的部分，光标与滚动位置得以保留；不进入撤销历史。
function externalChange(state: EditorState, value: string) {
  const current = state.doc.toString();
  if (current === value) return null;
  const shorter = Math.min(current.length, value.length);
  let from = 0;
  while (from < shorter && current.charCodeAt(from) === value.charCodeAt(from)) from += 1;
  let tail = 0;
  while (
    tail < shorter - from
    && current.charCodeAt(current.length - 1 - tail) === value.charCodeAt(value.length - 1 - tail)
  ) tail += 1;
  return {
    changes: { from, to: current.length - tail, insert: value.slice(from, value.length - tail) },
    annotations: [External.of(true), Transaction.addToHistory.of(false)],
  };
}

function revealRange(state: EditorState, reveal: EditorReveal) {
  const line = state.doc.line(Math.max(1, Math.min(reveal.line, state.doc.lines)));
  const from = Math.min(line.to, line.from + reveal.column);
  return EditorSelection.range(from, Math.min(line.to, from + reveal.length));
}

interface CodeEditorSurfaceProps {
  path: string;
  value: string;
  onChange: (value: string) => void;
  readOnly?: boolean;
  /// 提供时，撤销历史、光标和滚动位置按此 id 保存，切换标签后恢复
  stateId?: string;
  reveal?: EditorReveal | null;
  onRevealed?: () => void;
}

export function CodeEditorSurface(props: CodeEditorSurfaceProps) {
  // 每个文件一个独立的视图，任何编辑器状态都不会跨文件
  return <EditorInstance key={props.stateId ?? props.path} {...props} />;
}

function EditorInstance({ path, value, onChange, readOnly = false, stateId, reveal, onRevealed }: CodeEditorSurfaceProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const viewRef = useRef<EditorView | null>(null);
  const valueRef = useRef(value);
  const theme = useEditorTheme();
  const initialRef = useRef({ theme, readOnly });
  const highlight = value.length <= MAX_HIGHLIGHT_CHARS;

  useLayoutEffect(() => {
    const parent = hostRef.current;
    if (!parent) return;
    const snapshot = stateId ? getEditorSnapshot(stateId) : null;
    let state = snapshot?.state ?? EditorState.create({
      doc: valueRef.current,
      extensions: [
        BASE_EXTENSIONS,
        languageSlot.of([]),
        themeSlot.of(initialRef.current.theme),
        readOnlySlot.of(readOnlyExtension(initialRef.current.readOnly)),
      ],
    });
    // 标签在后台时文件可能已重新加载
    const change = externalChange(state, valueRef.current);
    if (change) state = state.update(change).state;

    const view = new EditorView({ state, parent, scrollTo: change ? undefined : snapshot?.scroll ?? undefined });
    viewRef.current = view;
    const release = stateId
      ? registerLiveEditor(stateId, () => ({ state: view.state, scroll: view.scrollSnapshot() }))
      : null;
    return () => {
      release?.();
      view.destroy();
      viewRef.current = null;
    };
  }, [stateId]);

  useLayoutEffect(() => {
    if (!viewRef.current) return;
    changeHandlers.set(viewRef.current, (next) => {
      valueRef.current = next;
      onChange(next);
    });
  }, [onChange, stateId]);

  useLayoutEffect(() => {
    const view = viewRef.current;
    // 自己刚发出的内容会原样回来，不必再比对全文
    if (!view || value === valueRef.current) return;
    valueRef.current = value;
    const change = externalChange(view.state, value);
    if (change) view.dispatch(change);
  }, [value]);

  useEffect(() => {
    viewRef.current?.dispatch({
      effects: [themeSlot.reconfigure(theme), readOnlySlot.reconfigure(readOnlyExtension(readOnly))],
    });
  }, [theme, readOnly, stateId]);

  useEffect(() => {
    let cancelled = false;
    const load = highlight ? languageLoaderFor(path) : null;
    void (load ? load() : Promise.resolve([]))
      .then((language) => {
        if (!cancelled) viewRef.current?.dispatch({ effects: languageSlot.reconfigure(language) });
      })
      .catch((error) => console.warn("[editor] language load failed", path, error));
    return () => {
      cancelled = true;
    };
  }, [path, highlight, stateId]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view || !reveal) return;
    const range = revealRange(view.state, reveal);
    view.dispatch({ selection: range, effects: EditorView.scrollIntoView(range, { y: "center" }) });
    view.focus();
    onRevealed?.();
  }, [reveal, onRevealed]);

  return <div ref={hostRef} dir="ltr" style={{ flex: 1, minHeight: 0, background: "var(--ci-code-bg)", overflow: "hidden" }} />;
}
