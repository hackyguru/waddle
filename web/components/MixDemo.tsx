"use client";

import { useCallback, useEffect, useRef, useState } from "react";
import { BAR, BARS, LOOP, RES, STYLES, entry, lanes, peaks, playMix, renderSong, type Style } from "./mix";

const MIN = 3;
const MAX = 14;
const LEAD = 2;

// grey until it plays, then the colours of the two decks
const REST = ["#d4d4d8", "#85858f"];
const LIVE = ["#38bdf8", "#f472b6"];
const GHOST = "rgba(255, 255, 255, 0.07)";

export function MixDemo() {
  const [flag, setFlag] = useState(6);
  const [style, setStyle] = useState<Style>("blend");
  const [playing, setPlaying] = useState(false);
  const [ready, setReady] = useState(false);
  const canvas = useRef<HTMLCanvasElement>(null);
  const bird = useRef<HTMLDivElement>(null);
  const songs = useRef<AudioBuffer[]>([]);
  const waves = useRef<Float32Array[]>([]);
  const ctx = useRef<AudioContext | null>(null);
  const mix = useRef<{ t0: number; from: number; to: number; stop: () => void } | null>(null);

  useEffect(() => {
    let live = true;
    Promise.all([renderSong(0), renderSong(1)])
      .then((s) => {
        if (!live) return;
        songs.current = s;
        waves.current = s.map(peaks);
        setReady(true);
      })
      .catch(() => {}); // no Web Audio: the page still reads fine without the demo sound
    return () => {
      live = false;
      mix.current?.stop();
      ctx.current?.close();
    };
  }, []);

  /** The first song above the line, the second below, each as loud as the mix makes it. */
  const draw = useCallback(
    (head: number | null) => {
      const c = canvas.current;
      if (!c) return;
      const dpr = window.devicePixelRatio || 1;
      const w = c.clientWidth;
      const h = c.clientHeight;
      if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) {
        c.width = Math.round(w * dpr);
        c.height = Math.round(h * dpr);
      }
      const g = c.getContext("2d")!;
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, w, h);
      const mid = h / 2;
      const start = flag + entry(style);
      const [wa, wb] = waves.current;
      for (let x = 0; x < w; x += 4) {
        const bar = (x / w) * BARS;
        const l = lanes(style, bar - flag);
        const level = (wave: Float32Array | undefined, pos: number) => {
          if (!wave) return 0.04;
          // the loudest bucket under this stroke, so kicks don't flicker in and out
          const i = Math.floor((((pos % LOOP) + LOOP) % LOOP) * RES);
          const n = Math.max(1, Math.ceil((4 / w) * BARS * RES));
          let m = 0;
          for (let k = 0; k < n; k++) m = Math.max(m, wave[(i + k) % wave.length]);
          return Math.pow(m, 0.65); // lifts the quieter notes between the kicks
        };
        const a = level(wa, bar) * (mid - 3);
        const b = level(wb, bar - start) * (mid - 3);
        g.globalAlpha = 1;
        g.fillStyle = GHOST;
        g.fillRect(x, mid - 1 - a, 2.5, a);
        g.fillRect(x, mid + 1, 2.5, b);
        g.globalAlpha = head != null && bar < head ? 0.35 : 1;
        g.fillStyle = (head != null ? LIVE : REST)[0];
        g.fillRect(x, mid - 1 - a * l.a, 2.5, a * l.a);
        g.fillStyle = (head != null ? LIVE : REST)[1];
        g.fillRect(x, mid + 1, 2.5, b * l.b);
      }
      g.globalAlpha = 1;
    },
    [flag, style],
  );

  const place = useCallback((bar: number, dancing: boolean) => {
    const el = bird.current;
    if (!el) return;
    const beat = bar * 4;
    const still = !dancing || window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    el.style.left = `${(bar / BARS) * 100}%`;
    el.style.setProperty("--tilt", still ? "0deg" : `${Math.sin(beat * Math.PI) * 11}deg`);
    el.style.setProperty("--hop", still ? "0px" : `${-Math.abs(Math.sin(beat * Math.PI)) * 6}px`);
  }, []);

  const stop = useCallback(() => {
    mix.current?.stop();
    mix.current = null;
    setPlaying(false);
  }, []);

  const start = useCallback(async () => {
    if (!songs.current.length) return;
    ctx.current ??= new AudioContext();
    await ctx.current.resume();
    mix.current?.stop();
    const from = flag - LEAD;
    const to = Math.min(BARS, flag + STYLES[style].len + 4);
    mix.current = { ...playMix(ctx.current, songs.current, style, flag, from, to), from, to };
    setPlaying(true);
  }, [flag, style]);

  // a new point or style while it plays: hear that one instead, once the hand has settled
  const wasPlaying = useRef(false);
  wasPlaying.current = playing;
  useEffect(() => {
    if (!wasPlaying.current) return;
    const t = setTimeout(() => wasPlaying.current && start(), 180);
    return () => clearTimeout(t);
  }, [start]);

  useEffect(() => {
    if (!playing) {
      const still = () => draw(null);
      still();
      place(flag - LEAD, false);
      const ro = new ResizeObserver(still);
      ro.observe(canvas.current!);
      return () => ro.disconnect();
    }
    let raf = 0;
    const tick = () => {
      const m = mix.current;
      if (!m || !ctx.current) return;
      const bar = m.from + Math.max(0, ctx.current.currentTime - m.t0) / BAR;
      if (bar >= m.to) return stop();
      draw(bar);
      place(bar, true);
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [playing, ready, draw, place, flag, stop]);

  const pct = (bar: number) => `${(bar / BARS) * 100}%`;
  return (
    <div className="mix">
      <div className={playing ? "strip on" : "strip"}>
        <div className="bird" ref={bird} aria-hidden="true">
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img src="/waddle/penguin.svg" alt="" draggable={false} />
        </div>
        <canvas ref={canvas} aria-hidden="true" />
        <div className="flag" style={{ left: pct(flag) }} aria-hidden="true">
          <span>Mix here</span>
        </div>
        <input
          type="range"
          min={MIN}
          max={MAX}
          step={1}
          value={flag}
          onChange={(e) => setFlag(Number(e.target.value))}
          aria-label="Where the mix starts"
          aria-valuetext={`Bar ${flag + 1}`}
          style={{ left: `calc(${pct(MIN)} - 22px)`, width: `calc(${pct(MAX - MIN)} + 44px)` }}
        />
      </div>
      <div className="wrap mix-bar">
        <button className="btn main play" onClick={playing ? stop : start} disabled={!ready}>
          <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            <path d={playing ? "M3 3h10v10H3z" : "M4 2l10 6-10 6z"} fill="currentColor" />
          </svg>
          {playing ? "Stop" : "Hear the mix"}
        </button>
        <fieldset>
          <legend>Transition</legend>
          {(Object.keys(STYLES) as Style[]).map((k) => (
            <label key={k}>
              <input type="radio" name="style" value={k} checked={style === k} onChange={() => setStyle(k)} />
              <span>{STYLES[k].name}</span>
            </label>
          ))}
        </fieldset>
      </div>
    </div>
  );
}
