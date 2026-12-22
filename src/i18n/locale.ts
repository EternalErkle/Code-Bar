export const SUPPORTED_LOCALES = ["zh-CN", "en-US", "ar"] as const;

export type SupportedLocale = typeof SUPPORTED_LOCALES[number];
export type LocaleSetting = "system" | SupportedLocale;

export const DEFAULT_LOCALE: SupportedLocale = "en-US";

/// Matches on the language part only, so every regional variant (en-GB, zh-TW, ar-EG)
/// gets the closest translation available.
function matchLanguage(value: string): SupportedLocale | null {
  const language = value.trim().toLowerCase().split(/[-_]/)[0];
  if (language === "zh") return "zh-CN";
  if (language === "en") return "en-US";
  if (language === "ar") return "ar";
  return null;
}

export function isSupportedLocale(value: string): value is SupportedLocale {
  return (SUPPORTED_LOCALES as readonly string[]).includes(value);
}

export function normalizeLocaleSetting(value: string | undefined): LocaleSetting {
  return matchLanguage(value ?? "") ?? "system";
}

export function resolveSupportedLocale(preferred: string | undefined | null): SupportedLocale {
  return matchLanguage(preferred ?? "") ?? DEFAULT_LOCALE;
}

export function resolveEffectiveLocale(locale: LocaleSetting, systemLocale?: string | null): SupportedLocale {
  if (locale !== "system") return locale;
  return resolveSupportedLocale(systemLocale ?? (typeof navigator !== "undefined" ? navigator.language : undefined));
}

export function isRtlLocale(locale: SupportedLocale) {
  return locale === "ar";
}

export function getLocaleDirection(locale: SupportedLocale): "ltr" | "rtl" {
  return isRtlLocale(locale) ? "rtl" : "ltr";
}
