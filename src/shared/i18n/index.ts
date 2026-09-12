import { useCallback } from "react";
import { useLang } from "./store";
import { zh } from "./zh";

export type Vars = Record<string, string | number>;

/// Look up a translation. English is the source language: the key itself is
/// the English text, zh looks up the dictionary, and anything missing falls
/// back to the key. `{name}` placeholders are replaced with `vars`.
export function translate(key: string, vars?: Vars): string {
  let s = useLang.getState().lang === "zh" ? (zh[key] ?? key) : key;
  if (vars) {
    for (const [k, v] of Object.entries(vars)) {
      s = s.split(`{${k}}`).join(String(v));
    }
  }
  return s;
}

/// Subscribe to the language and get a `t()`. Re-renders on language change.
export function useT() {
  useLang((s) => s.lang);
  return useCallback(translate, []);
}
