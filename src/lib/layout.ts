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
};

const KEY = "waddle.layout";

function load(): Layout {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "{}");
    return { waves: v.waves !== false, lowerH: typeof v.lowerH === "number" ? v.lowerH : null, lib: v.lib !== false, elapsed: v.elapsed === true, compact: v.compact === true };
  } catch {
    return { waves: true, lowerH: null, lib: true, elapsed: false, compact: false };
  }
}

export const useLayout = create<Layout>(() => load());

useLayout.subscribe((s) => {
  try {
    localStorage.setItem(KEY, JSON.stringify({ waves: s.waves, lowerH: s.lowerH, lib: s.lib, elapsed: s.elapsed, compact: s.compact }));
  } catch {
    /* storage unavailable: the layout just isn't remembered */
  }
});
