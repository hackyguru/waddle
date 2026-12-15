import { useEffect, useMemo, useRef, useState } from "react";
import { api, fmtTime, livePos, LyricHit, LyricsView, toast, useStore } from "../lib/api";
import { Icon } from "./ui";
import { rememberLyrics, songOf } from "../lib/lyrics";
import { placeMixPoint } from "../lib/mixpoint";

/** A song's lyrics, polled while they're being found. `start` = find them now if needed. */
export function useLyrics(trackId: number | null | undefined, start = false) {
  const [v, setV] = useState<LyricsView | null>(null);
  useEffect(() => {
    setV(null);
    if (trackId == null) return;
    let live = true;
    let timer = 0;
    const load = (begin: boolean) =>
      api
        .getLyrics(trackId, begin)
        .then((x) => {
          if (!live) return;
          setV(x);
          if (x.state === "ready") rememberLyrics(trackId, x);
          // working → check again; not found yet → check now and then (prepared in the background)
          if (x.state === "working") timer = window.setTimeout(() => load(false), 800);
          else if (x.state === "none") timer = window.setTimeout(() => load(false), 4000);
        })
        .catch(() => {});
    load(start);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [trackId, start]);
  return v;
}

function useFrame() {
  const [, set] = useState(0);
  useEffect(() => {
    let raf = 0;
    let last = 0;
    const loop = (t: number) => {
      if (t - last > 100) {
        last = t;
        set((x) => (x + 1) % 1e6);
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);
}

const FADES: [string, number][] = [
  ["Off", 0],
  ["¼", 0.25],
  ["½", 0.5],
  ["1", 1],
  ["2", 2],
];

/** Fade in / fade out on every repeat of a deck's loop (in beats); live, and kept by the deck. */
export function LoopFades({ deck }: { deck: number }) {
  const f = useStore((s) => s.ui?.engine.decks[deck].loop_fade) ?? [0, 0];
  const set = (k: 0 | 1, v: number) => {
    const n: [number, number] = [f[0], f[1]];
    n[k] = v;
    api.setLoopFade(deck, n[0], n[1]).catch((e) => toast(String(e)));
  };
  return (
    <div className="loop-fades">
      {(["Fade in", "Fade out"] as const).map((lbl, k) => (
        <div key={lbl} className="lf-row" title={k === 0 ? "Each repeat rises from silence over this many beats" : "Each repeat dies away over its last beats"}>
          <span className="lp-lbl">{lbl}</span>
          {FADES.map(([l, v]) => (
            <button key={l} className={`lp-chip ${Math.abs(f[k] - v) < 1e-3 ? "on" : ""}`} onClick={() => set(k as 0 | 1, v)}>
              {l}
            </button>
          ))}
          <span className="lp-lbl">{k === 0 ? "" : "beats"}</span>
        </div>
      ))}
    </div>
  );
}

const BAR_CHOICES: [string, number | undefined][] = [
  ["Auto", undefined],
  ["1", 1],
  ["2", 2],
  ["4", 4],
  ["8", 8],
];

/** Lyrics of a song: find a phrase, jump to a line, or loop it on the deck in time. */
export function LyricsPanel({ deck, x, y, onClose }: { deck: number; x: number; y: number; onClose: () => void }) {
  const tracks = useStore((s) => s.tracks);
  const deckTid = useStore((s) => s.ui?.engine.decks[deck].track_id ?? null);
  const otherTid = useStore((s) => s.ui?.engine.decks[1 - deck].track_id ?? null);
  const songs = useMemo(() => tracks.filter((t) => t.status === "ok" && !t.path.startsWith("stem://")).sort((a, b) => a.title.localeCompare(b.title)), [tracks]);
  const [song, setSong] = useState<number | null>(() => songOf(deckTid) ?? songOf(otherTid) ?? null);
  const ly = useLyrics(song, true);
  const [q, setQ] = useState("");
  const [bars, setBars] = useState<number | undefined>(undefined);
  const [vocalsOnly, setVocalsOnly] = useState(true);
  const [hits, setHits] = useState<LyricHit[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const ref = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const onDeck = song != null && songOf(deckTid) === song;
  useFrame();

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    const onDown = (e: PointerEvent) => !ref.current?.contains(e.target as Node) && !(e.target as HTMLElement).closest?.(`[data-ai="lyrics:${deck}"]`) && onClose();
    window.addEventListener("keydown", onKey);
    window.addEventListener("pointerdown", onDown, true);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("pointerdown", onDown, true);
    };
  }, [onClose, deck]);

  // search as you type, once the lyrics are known
  useEffect(() => {
    setHits(null);
    if (song == null || ly?.state !== "ready" || q.trim().length < 2) return;
    let live = true;
    const t = setTimeout(() => {
      api
        .findLyric(song, q, bars)
        .then((h) => live && setHits(h))
        .catch((e) => live && toast(String(e)));
    }, 200);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [song, q, bars, ly?.state]);

  const loop = (o: { phrase?: string; occurrence?: number; startSec?: number; endSec?: number }, key: string) => {
    if (song == null) return;
    setBusy(key);
    api
      .lyricLoop({ deck, trackId: song, bars, vocalsOnly, ...o })
      .then((m) => toast(m, { label: "Leave loop", run: () => api.exitLoop(deck) }, 7000))
      .catch((e) => toast(String(e)))
      .finally(() => setBusy(null));
  };

  /** Mix out of the song once this line is sung. */
  const mixAfter = (end: number, line: string, e: React.MouseEvent) => {
    placeMixPoint(deck, { lineEnd: end, line }, e.clientX, e.clientY);
    onClose();
  };
  const mixBtn = (end: number, line: string) =>
    onDeck && (
      <button className="lp-btn loop" title="Mix out after this line" aria-label="Mix out after this line" onClick={(e) => mixAfter(end, line, e)}>
        <Icon name="flag" size={12} />
      </button>
    );

  const pos = onDeck ? livePos(deck) : -1;
  const cur = ly?.lines.findIndex((l) => pos >= l.s - 0.15 && pos < l.e + 0.4) ?? -1;
  useEffect(() => {
    if (cur < 0 || q) return;
    const el = listRef.current?.querySelector(`[data-line="${cur}"]`) as HTMLElement | null;
    el?.scrollIntoView({ block: "nearest" });
  }, [cur, q]);

  const W = 440;
  const left = Math.max(8, Math.min(x - W / 2, window.innerWidth - W - 8));
  const top = Math.max(8, Math.min(y + 6, window.innerHeight - 470));
  const bold = (line: string, words: string) => {
    const i = line.toLowerCase().indexOf(words.toLowerCase());
    if (i < 0) return line;
    return (
      <>
        {line.slice(0, i)}
        <b>{line.slice(i, i + words.length)}</b>
        {line.slice(i + words.length)}
      </>
    );
  };

  return (
    <div ref={ref} className="lyrics-panel" style={{ left, top, width: W }}>
      <div className="lp-head">
        <span className="lp-title">
          Lyrics <Icon name="right" size={11} /> Deck {deck + 1}
        </span>
        <select value={song ?? ""} onChange={(e) => setSong(e.target.value ? Number(e.target.value) : null)} title="Song to search">
          <option value="">Pick a song…</option>
          {songs.map((t) => (
            <option key={t.id} value={t.id}>
              {t.title} — {t.artist}
            </option>
          ))}
        </select>
        <button className="lp-x" onClick={onClose} title="Close">
          <Icon name="x" size={12} />
        </button>
      </div>
      <input
        className="lp-search"
        autoFocus
        placeholder="Type a lyric… e.g. waiting for love"
        value={q}
        onChange={(e) => setQ(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && hits?.length) loop({ phrase: q, occurrence: hits[0].occurrence }, "h0");
        }}
      />
      <div className="lp-opts">
        <span className="lp-lbl">Loop</span>
        {BAR_CHOICES.map(([l, n]) => (
          <button key={l} className={`lp-chip ${bars === n ? "on" : ""}`} onClick={() => setBars(n)} title={n ? `${n} bar${n > 1 ? "s" : ""}` : "Just long enough for the words (1, 2, 4 or 8 bars)"}>
            {l}
          </button>
        ))}
        <span className="lp-lbl">bars</span>
        <label className="lp-check" title="Turn this deck's music off so only the voice repeats over the other deck">
          <input type="checkbox" checked={vocalsOnly} onChange={(e) => setVocalsOnly(e.target.checked)} /> Vocals only
        </label>
      </div>
      <LoopFades deck={deck} />
      <div className="lp-body" ref={listRef}>
        {song == null ? (
          <div className="lp-msg">No song</div>
        ) : !ly || ly.state === "working" || ly.state === "none" ? (
          <div className="lp-msg">
            <span className="lp-spin" /> Listening…
            <small>First run downloads the lyrics model (1.6 GB)</small>
          </div>
        ) : ly.state === "error" ? (
          <div className="lp-msg err">Couldn't get the lyrics: {ly.error}</div>
        ) : q.trim().length >= 2 ? (
          hits == null ? (
            <div className="lp-msg">Searching…</div>
          ) : hits.length === 0 ? (
            <div className="lp-msg">
              No match
            </div>
          ) : (
            hits.map((h, k) => (
              <div key={k} className="lp-row hit">
                <span className="lp-time">{fmtTime(h.start_sec)}</span>
                <span className="lp-text">{bold(h.line, h.words)}</span>
                <span className="lp-bars" title="Bars the loop takes">
                  {h.end_bar - h.start_bar} bar{h.end_bar - h.start_bar === 1 ? "" : "s"}
                </span>
                {onDeck && (
                  <button className="lp-btn" title="Jump there on this deck" onClick={() => api.seek(deck, Math.max(0, h.start_sec - 0.05))}>
                    <Icon name="play" size={10} />
                  </button>
                )}
                {mixBtn(h.end_sec, h.words)}
                <button className={`lp-btn loop ${busy === `h${k}` ? "busy" : ""}`} title={`Loop “${h.words}” on Deck ${deck + 1}, in time with the other deck`} onClick={() => loop({ phrase: q, occurrence: h.occurrence }, `h${k}`)}>
                  <Icon name="loop" size={12} /> Loop
                </button>
              </div>
            ))
          )
        ) : ly.lines.length === 0 ? (
          <div className="lp-msg">No singing found in this song.</div>
        ) : (
          ly.lines.map((l, k) => (
            <div key={k} data-line={k} className={`lp-row ${k === cur ? "cur" : ""}`}>
              <span className="lp-time">{fmtTime(l.s)}</span>
              <span className={`lp-text ${onDeck ? "click" : ""}`} onClick={() => onDeck && api.seek(deck, Math.max(0, l.s - 0.05))} title={onDeck ? "Jump here" : ""}>
                {l.text}
              </span>
              {mixBtn(l.e, l.text)}
              <button className={`lp-btn loop ${busy === `l${k}` ? "busy" : ""}`} title={`Loop this line on Deck ${deck + 1}, in time with the other deck`} onClick={() => loop({ startSec: l.s, endSec: l.e }, `l${k}`)}>
                <Icon name="loop" size={12} />
              </button>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
