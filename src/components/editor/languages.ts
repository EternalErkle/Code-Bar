import type { Extension } from "@codemirror/state";

type LanguageLoader = () => Promise<Extension>;

const javascript = (options: { jsx?: boolean; typescript?: boolean }): LanguageLoader =>
  async () => (await import("@codemirror/lang-javascript")).javascript(options);

const css: LanguageLoader = async () => (await import("@codemirror/lang-css")).css();
const html: LanguageLoader = async () => (await import("@codemirror/lang-html")).html();
const json: LanguageLoader = async () => (await import("@codemirror/lang-json")).json();
const markdown: LanguageLoader = async () => (await import("@codemirror/lang-markdown")).markdown();
const python: LanguageLoader = async () => (await import("@codemirror/lang-python")).python();
const rust: LanguageLoader = async () => (await import("@codemirror/lang-rust")).rust();
const yaml: LanguageLoader = async () => (await import("@codemirror/lang-yaml")).yaml();

const shell: LanguageLoader = async () => {
  const [{ StreamLanguage }, mode] = await Promise.all([
    import("@codemirror/language"),
    import("@codemirror/legacy-modes/mode/shell"),
  ]);
  return StreamLanguage.define(mode.shell);
};

const powershell: LanguageLoader = async () => {
  const [{ StreamLanguage }, mode] = await Promise.all([
    import("@codemirror/language"),
    import("@codemirror/legacy-modes/mode/powershell"),
  ]);
  return StreamLanguage.define(mode.powerShell);
};

const toml: LanguageLoader = async () => {
  const [{ StreamLanguage }, mode] = await Promise.all([
    import("@codemirror/language"),
    import("@codemirror/legacy-modes/mode/toml"),
  ]);
  return StreamLanguage.define(mode.toml);
};

const BY_EXTENSION: Record<string, LanguageLoader> = {
  js: javascript({ jsx: true }),
  jsx: javascript({ jsx: true }),
  mjs: javascript({}),
  cjs: javascript({}),
  ts: javascript({ typescript: true }),
  mts: javascript({ typescript: true }),
  cts: javascript({ typescript: true }),
  tsx: javascript({ jsx: true, typescript: true }),
  json,
  jsonc: json,
  webmanifest: json,
  md: markdown,
  markdown,
  mdx: markdown,
  rs: rust,
  py: python,
  pyi: python,
  css,
  scss: css,
  less: css,
  html,
  htm: html,
  vue: html,
  svelte: html,
  svg: html,
  xml: html,
  toml,
  yaml,
  yml: yaml,
  sh: shell,
  bash: shell,
  zsh: shell,
  ps1: powershell,
  psm1: powershell,
};

const BY_NAME: Record<string, LanguageLoader> = {
  "cargo.lock": toml,
  "poetry.lock": toml,
  "uv.lock": toml,
  ".bashrc": shell,
  ".zshrc": shell,
  ".profile": shell,
  ".env": shell,
};

export function languageLoaderFor(path: string): LanguageLoader | null {
  const name = path.slice(path.lastIndexOf("/") + 1).toLowerCase();
  return BY_NAME[name] ?? BY_EXTENSION[name.slice(name.lastIndexOf(".") + 1)] ?? null;
}
