import { create } from "zustand";
import { getAnalysis, useStore, type Analysis } from "./api";
import { lyricsNow } from "./lyrics";

/** A point the DJ placed on a song: the mix out of it starts on this bar (0-based). */
export type MixPoint = { deck: number; track: number; bar: number; line?: string };

export const useMixPoint = create<{
  point: MixPoint | null;
  /** where the list of transitions is open */
  menu: { x: number; y: number } | null;
  /** the deck whose waveform is waiting for a click to place the point */
  placing: number | null;
}>(() => ({ point: null, menu: null, placing: null }));

const barSec = (an: Analysis) => 240 / an.bpm;
export const barTime = (an: Analysis, bar: number) => an.first_beat + bar * barSec(an);

/** Place the point on a deck and open the list of transitions next to it. */
export function placeMixPoint(deck: number, at: { t: number } | { lineEnd: number; line: string }, x: number, y: number) {
  const track = useStore.getState().ui?.engine.decks[deck].track_id ?? null;
  const an = getAnalysis(track);
  if (track == null || !an) return;
  // a lyric: the first bar line once it's sung (a word just over the line still counts as done)
  const raw = "t" in at ? Math.round((at.t - an.first_beat) / barSec(an)) : Math.ceil((at.lineEnd - an.first_beat) / barSec(an) - 0.1);
  const bar = Math.max(0, Math.min(an.bars - 1, raw));
  useMixPoint.setState({ point: { deck, track, bar, line: "line" in at ? at.line : undefined }, menu: { x, y }, placing: null });
}

/** The line sung at (or last before) a time of the deck's song. */
export function lineAt(trackId: number | null, t: number) {
  const ly = lyricsNow(trackId);
  if (ly?.state !== "ready") return null;
  return ly.lines.find((l, k) => t >= l.s - 0.2 && t < (ly.lines[k + 1]?.s ?? l.e + 2)) ?? null;
}

/** The placed point, if it's on this deck's current song. */
export function pointOn(deck: number, trackId: number | null, p = useMixPoint.getState().point): MixPoint | null {
  return p && p.deck === deck && p.track === trackId ? p : null;
}
