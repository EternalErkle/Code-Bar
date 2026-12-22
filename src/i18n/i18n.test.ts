import { describe, expect, it } from "vitest";
import { normalizeLocaleSetting, resolveSupportedLocale } from "./locale";
import { localeMessages, type MessageTree } from "./messages";

const sources = import.meta.glob<string>(["../**/*.{ts,tsx}", "!../**/*.test.*"], {
  query: "?raw",
  import: "default",
  eager: true,
});

function flatten(tree: MessageTree, prefix = ""): Map<string, string> {
  return new Map(Object.entries(tree).flatMap(([key, value]) =>
    typeof value === "string" ? [[prefix + key, value] as const] : [...flatten(value, `${prefix}${key}.`)]
  ));
}

/// Plural forms differ per language ("_one" exists in English but not in Chinese),
/// so only the base key has to exist everywhere.
const withoutPluralForms = (messages: Map<string, string>) => new Map(
  [...messages].filter(([key]) => {
    const base = key.replace(/_(zero|one|two|few|many|other)$/, "");
    return base === key || !messages.has(base);
  })
);

const variables = (text: string) => (text.match(/\{\{\w+\}\}/g) ?? []).sort();

describe("locale matching", () => {
  it.each([
    ["en-GB", "en-US"], ["en_AU", "en-US"], ["en", "en-US"],
    ["zh-TW", "zh-CN"], ["zh-Hans-CN", "zh-CN"],
    ["ar-EG", "ar"],
    ["fr-FR", "en-US"], ["", "en-US"], [undefined, "en-US"],
  ])("resolves %s to %s", (tag, expected) => {
    expect(resolveSupportedLocale(tag)).toBe(expected);
  });

  it("keeps an unknown saved setting on system", () => {
    expect(normalizeLocaleSetting("system")).toBe("system");
    expect(normalizeLocaleSetting("fr")).toBe("system");
    expect(normalizeLocaleSetting(undefined)).toBe("system");
  });
});

describe("messages", () => {
  const english = flatten(localeMessages["en-US"]);

  it.each(["zh-CN", "ar"] as const)("%s has the same keys and variables as English", (locale) => {
    const messages = withoutPluralForms(flatten(localeMessages[locale]));
    const expected = withoutPluralForms(english);
    expect([...messages.keys()].sort()).toEqual([...expected.keys()].sort());
    for (const [key, text] of expected) {
      expect(variables(messages.get(key)!), key).toEqual(variables(text));
    }
  });

  it("defines every literal key the source uses", () => {
    const missing = Object.entries(sources).flatMap(([file, source]) =>
      [...source.matchAll(/\bt\(\s*"([\w.]+)"/g)]
        .map((match) => match[1])
        .filter((key) => !english.has(key))
        .map((key) => `${file}: ${key}`)
    );
    expect(missing).toEqual([]);
  });
});
