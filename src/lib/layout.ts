import { create } from "zustand";

/** Window layout the user chose: the big waveforms on / off, and the library's height. */
type Layout = {
  waves: boolean;
  /** library + AI panel height in px; null = automatic */
  lowerH: number | null;
  /** library shown under the decks (off = focus on the decks) */
  lib: boolean;
  /** deck clocks count up (elapsed) instead of down (remaining) */
  elapsed: boolean;
  /** shorter library rows */
  compact: boolean;
  /** docked AI panel width in px; null = automatic */
  aiW: number | null;
  /** AI panel shrunk to a slim strip */
  aiMin: boolean;
  /** library columns the user hid */
  hidden: string[];
  /** interface size (webview zoom), 1 = normal */
  zoom: number;
};

/** Interface sizes ⌘+ / ⌘− step through. */
export const ZOOMS = [0.8, 0.9, 1, 1.1, 1.25, 1.4];

const KEY = "waddle.layout";

function load(): Layout {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "{}");
    return { waves: v.waves !== false, lowerH: typeof v.lowerH === "number" ? v.lowerH : null, lib: v.lib !== false, elapsed: v.elapsed === true, compact: v.compact === true, aiW: typeof v.aiW === "number" ? v.aiW : null, aiMin: v.aiMin === true, hidden: Array.isArray(v.hidden) ? v.hidden.filter((x: unknown) => typeof x === "string") : [], zoom: ZOOMS.includes(v.zoom) ? v.zoom : 1 };
  } catch {
    return { waves: true, lowerH: null, lib: true, elapsed: false, compact: false, aiW: null, aiMin: false, hidden: [], zoom: 1 };
  }
}

export const useLayout = create<Layout>(() => load());

useLayout.subscribe((s) => {
  try {
    localStorage.setItem(KEY, JSON.stringify({ waves: s.waves, lowerH: s.lowerH, lib: s.lib, elapsed: s.elapsed, compact: s.compact, aiW: s.aiW, aiMin: s.aiMin, hidden: s.hidden, zoom: s.zoom }));
  } catch {
    /* storage unavailable: the layout just isn't remembered */
  }
});

/** Shrink the AI panel to its strip, or bring it back. */
export function toggleAI() {
  useLayout.setState((s) => ({ aiMin: !s.aiMin }));
}

/** When the set should finish (unix seconds), if the DJ picked a time. */
export const useSetEnd = create<{ at: number | null }>(() => ({ at: Number(localStorage.getItem("waddle.endAt")) || null }));
useSetEnd.subscribe(({ at }) => {
  try {
    if (at) localStorage.setItem("waddle.endAt", String(at));
    else localStorage.removeItem("waddle.endAt");
  } catch {
    /* not remembered */
  }
});
