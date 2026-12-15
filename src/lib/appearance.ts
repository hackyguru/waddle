import { create } from "zustand";
import { THEME } from "./theme";

/** Accent colours the user can pick; [base, lighter, text]. */
export const ACCENTS: Record<string, [string, string, string]> = {
  Violet: ["#8b7cff", "#a397ff", "#b9b0ff"],
  Blue: ["#3b82f6", "#60a5fa", "#93c5fd"],
  Teal: ["#14b8a6", "#2dd4bf", "#5eead4"],
  Lime: ["#84cc16", "#a3e635", "#bef264"],
  Amber: ["#f59e0b", "#fbbf24", "#fcd34d"],
  Coral: ["#f43f5e", "#fb7185", "#fda4af"],
  Silver: ["#a1a1aa", "#d4d4d8", "#e4e4e7"],
};

const KEY = "waddle.accent";

export const useAppearance = create<{ accent: string }>(() => {
  let a = "Violet";
  try {
    const v = localStorage.getItem(KEY);
    if (v && ACCENTS[v]) a = v;
  } catch {
    /* no storage: default accent */
  }
  return { accent: a };
});

function apply(name: string) {
  const [base, hi, text] = ACCENTS[name] ?? ACCENTS.Violet;
  const r = document.documentElement.style;
  r.setProperty("--accent", base);
  r.setProperty("--accent-hi", hi);
  r.setProperty("--accent-text", text);
  r.setProperty("--sel", `color-mix(in srgb, ${base} 16%, transparent)`);
  THEME.accent = base;
  THEME.accentText = text;
}

apply(useAppearance.getState().accent);
useAppearance.subscribe((s) => {
  apply(s.accent);
  try {
    localStorage.setItem(KEY, s.accent);
  } catch {
    /* not remembered */
  }
});
