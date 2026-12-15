/** Colours for everything drawn on canvas / SVG. Keep in step with the tokens in styles.css. */
export const THEME = {
  bg: "#0d0d10",
  text: "#ededef",
  dim: "#71717a",
  accent: "#8b7cff",
  accentText: "#b9b0ff",
  amber: "#fbbf24",
  ok: "#34d399",
  /** deck A, deck B */
  deck: ["#38bdf8", "#f472b6"] as const,
  /** waveform bands per deck: lows (outline), mids, highs (core) — one hue per deck */
  bands: [
    ["#0284c7", "#7dd3fc", "#f0f9ff"],
    ["#db2777", "#f9a8d4", "#fdf2f8"],
  ] as const,
};
