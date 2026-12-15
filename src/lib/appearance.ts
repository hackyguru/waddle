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
    if (v && (ACCENTS[v] || /^#[0-9a-f]{6}$/i.test(v))) a = v;
  } catch {
    /* no storage: default accent */
  }
  return { accent: a };
});

/** A hex colour mixed toward white by t (0..1). */
function lighten(hex: string, t: number): string {
  const n = parseInt(hex.slice(1), 16);
  const ch = (sh: number) => Math.round(((n >> sh) & 255) + (255 - ((n >> sh) & 255)) * t);
  return `#${[16, 8, 0].map((sh) => ch(sh).toString(16).padStart(2, "0")).join("")}`;
}

/** A preset's colours, or a custom "#rrggbb" with its lighter shades worked out. */
export function accentColors(name: string): [string, string, string] {
  if (ACCENTS[name]) return ACCENTS[name];
  if (/^#[0-9a-f]{6}$/i.test(name)) return [name, lighten(name, 0.2), lighten(name, 0.45)];
  return ACCENTS.Violet;
}

function apply(name: string) {
  const [base, hi, text] = accentColors(name);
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
