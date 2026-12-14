import { create } from "zustand";

/** Window layout the user chose: the big waveforms on / off, and the library's height. */
type Layout = {
  waves: boolean;
  /** library + AI panel height in px; null = automatic */
  lowerH: number | null;
};

const KEY = "waddle.layout";

function load(): Layout {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "{}");
    return { waves: v.waves !== false, lowerH: typeof v.lowerH === "number" ? v.lowerH : null };
  } catch {
    return { waves: true, lowerH: null };
  }
}

export const useLayout = create<Layout>(() => load());

useLayout.subscribe((s) => {
  try {
    localStorage.setItem(KEY, JSON.stringify({ waves: s.waves, lowerH: s.lowerH }));
  } catch {
    /* storage unavailable: the layout just isn't remembered */
  }
});
