import type { Track } from "./api";

/** The played songs as text: "00:00 Artist – Title" from the set's start (chapter-style),
 *  or a numbered list when there are no start times or the list is filtered. */
export function tracklist(rows: Track[], at: number[] | undefined, filtered: unknown): string {
  const name = (t: Track) => `${t.artist ? `${t.artist} – ` : ""}${t.title}`;
  if (!at || at.length !== rows.length || filtered) return rows.map((t, i) => `${i + 1}. ${name(t)}`).join("\n");
  const t0 = at[0];
  const stamp = (s: number) => {
    const x = Math.max(0, Math.round(s - t0));
    const h = Math.floor(x / 3600);
    const m = Math.floor((x % 3600) / 60);
    const ss = String(x % 60).padStart(2, "0");
    return h ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${String(m).padStart(2, "0")}:${ss}`;
  };
  return rows.map((t, i) => `${stamp(at[i])} ${name(t)}`).join("\n");
}
