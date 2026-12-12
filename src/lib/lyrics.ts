import { api, LyricsView, useStore } from "./api";

// Lyrics for drawing (waveforms, strips): read every frame, fetched in the background.
const cache = new Map<number, LyricsView>();
const asked = new Map<number, number>();

/** The original song behind a track (a stem has none here). */
export function songOf(trackId: number | null | undefined): number | null {
  if (trackId == null) return null;
  const t = useStore.getState().byId.get(trackId);
  return t && !t.path.startsWith("stem://") ? t.id : null;
}

/** Lyrics of a song if known (non-blocking; checks again now and then until they're ready). */
export function lyricsNow(trackId: number | null | undefined): LyricsView | null {
  const id = songOf(trackId);
  if (id == null) return null;
  const c = cache.get(id);
  if (c?.state === "ready" || c?.state === "error") return c;
  const wait = c?.state === "working" ? 800 : 4000;
  if (Date.now() - (asked.get(id) ?? 0) > wait) {
    asked.set(id, Date.now());
    api.getLyrics(id, false).then((v) => cache.set(id, v)).catch(() => {});
  }
  return c ?? null;
}

export function rememberLyrics(trackId: number, v: LyricsView) {
  cache.set(trackId, v);
}
