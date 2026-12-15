import { useEffect, useRef, useState } from "react";
import { getAnalysis, getWaveform, livePos, useStore, SECTION_COLORS, api, toast } from "../lib/api";
import { lyricsNow, songOf } from "../lib/lyrics";
import { barTime, lineAt, placeMixPoint, pointOn, useMixPoint } from "../lib/mixpoint";
import { fmtBeats } from "./DeckPerf";
import type { DeckStatus } from "../lib/api";
import { useCues } from "../lib/api";
import { Icon, Popover } from "./ui";
import { usePalette } from "./Palette";
import { THEME } from "../lib/theme";

const HOT_COLORS = ["#3ddc84", "#2f8cff", THEME.amber, "#ff5a8a", "#b78cff", "#3dd6dc", "#ffe14d", "#ff6a3d"];

/** The loop to show (and drag) on a deck: a manual loop first, else a looping / playing part. */
function loopOf(d: DeckStatus): { s: number; e: number; on: boolean; kind: "manual" | "part" } | null {
  const part = !!d.region && (d.segment || d.repeat);
  if (d.mloop && (d.mloop_on || !part)) return { s: d.mloop[0], e: d.mloop[1], on: !!d.mloop_on, kind: "manual" };
  if (d.region && (d.segment || d.repeat)) return { s: d.region[0], e: d.region[1], on: true, kind: "part" };
  return null;
}


export function useCanvasLoop(draw: (ctx: CanvasRenderingContext2D, w: number, h: number) => void) {
  const ref = useRef<HTMLCanvasElement>(null);
  const drawRef = useRef(draw);
  drawRef.current = draw;
  useEffect(() => {
    let raf = 0;
    const loop = () => {
      const c = ref.current;
      if (c) {
        const dpr = window.devicePixelRatio || 1;
        const w = Math.round(c.clientWidth * dpr);
        const h = Math.round(c.clientHeight * dpr);
        if (c.width !== w || c.height !== h) {
          c.width = w;
          c.height = h;
        }
        const ctx = c.getContext("2d");
        if (ctx && w > 0 && h > 0) drawRef.current(ctx, w, h);
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);
  return ref;
}

/** Large scrolling 3-band waveform with beat grid, playhead in the centre. */
export function ScrollingWave({ deck, seconds = 9 }: { deck: number; seconds?: number }) {
  const ref = useCanvasLoop((ctx, w, h) => {
    const ui = useStore.getState().ui;
    ctx.fillStyle = THEME.bg;
    ctx.fillRect(0, 0, w, h);
    const d = ui?.engine.decks[deck];
    const id = d?.track_id ?? null;
    const wf = getWaveform(id);
    const an = getAnalysis(id);
    const mid = h / 2;
    if (!d || id == null) {
      const dpr = window.devicePixelRatio || 1;
      // a faint centre line in the deck's colour, and a hint
      ctx.fillStyle = THEME.deck[deck];
      ctx.globalAlpha = 0.25;
      ctx.fillRect(0, Math.round(mid), w, Math.max(1, Math.round(dpr)));
      ctx.globalAlpha = 1;
      ctx.font = `500 ${12 * dpr}px -apple-system, system-ui, sans-serif`;
      ctx.textAlign = "center";
      const label = `Deck ${deck + 1}`;
      const tw = ctx.measureText(label).width;
      ctx.fillStyle = THEME.bg;
      ctx.fillRect(w / 2 - tw / 2 - 12 * dpr, mid - 10 * dpr, tw + 24 * dpr, 20 * dpr);
      ctx.fillStyle = THEME.dim;
      ctx.fillText(label, w / 2, mid + 4 * dpr);
      return;
    }
    const pos = livePos(deck);
    const rate = d.rate || 1;
    const span = seconds * rate; // track-seconds visible
    const t0 = pos - span / 2;
    const secPerPx = span / w;

    // transition zones
    const tr = ui!.engine.transition;
    if (an && tr) {
      const beatSec = 60 / an.bpm;
      if (tr.from_deck === deck) {
        const s = an.first_beat + tr.trigger_beat * beatSec;
        const e = s + tr.length_beats * beatSec;
        const x0 = (s - t0) / secPerPx;
        const x1 = (e - t0) / secPerPx;
        ctx.fillStyle = tr.state === "running" ? "rgba(251,191,36,0.10)" : "rgba(120,170,255,0.08)";
        ctx.fillRect(x0, 0, x1 - x0, h);
        ctx.fillStyle = tr.state === "running" ? THEME.amber : "#5b8fff";
        ctx.fillRect(x0, 0, 2, h);
      }
    }

    // beat grid
    if (an) {
      const beatSec = 60 / an.bpm;
      const firstK = Math.ceil((t0 - an.first_beat) / beatSec);
      for (let k = firstK; ; k++) {
        const t = an.first_beat + k * beatSec;
        const x = (t - t0) / secPerPx;
        if (x > w) break;
        const bar = k % 4 === 0;
        const phrase = k % 32 === 0;
        ctx.fillStyle = phrase ? "rgba(255,80,80,0.55)" : bar ? "rgba(255,255,255,0.22)" : "rgba(255,255,255,0.07)";
        ctx.fillRect(Math.round(x), 0, phrase ? 2 : 1, h);
        if (phrase && k >= 0) {
          ctx.fillStyle = "rgba(255,90,90,0.9)";
          ctx.font = `${9 * (window.devicePixelRatio || 1)}px ui-monospace, monospace`;
          ctx.textAlign = "left";
          ctx.fillText(String(k / 4 + 1), x + 4, 11 * (window.devicePixelRatio || 1));
        }
      }
    }

    if (wf) {
      const amp = (h / 2) * 0.92;
      const layers: [Uint8Array, string, number][] = [
        [wf.low, THEME.bands[deck][0], 1],
        [wf.mid, THEME.bands[deck][1], 0.8],
        [wf.high, THEME.bands[deck][2], 0.55],
      ];
      for (const [arr, color, scale] of layers) {
        ctx.beginPath();
        for (let x = 0; x < w; x += 2) {
          const t = t0 + x * secPerPx;
          const i0 = Math.floor(t * wf.fps);
          const i1 = Math.max(i0 + 1, Math.floor((t + 2 * secPerPx) * wf.fps));
          let v = 0;
          for (let i = Math.max(0, i0); i < Math.min(arr.length, i1); i++) v = Math.max(v, arr[i]);
          if (v === 0) continue;
          const hh = (v / 255) * amp * scale;
          ctx.rect(x, mid - hh, 2, hh * 2);
        }
        ctx.fillStyle = color;
        ctx.fill();
      }
      // the played side recedes; both ends fade into the panel
      const g = ctx.createLinearGradient(0, 0, w, 0);
      g.addColorStop(0, "rgba(13,13,16,0.85)");
      g.addColorStop(0.5, "rgba(13,13,16,0.45)");
      g.addColorStop(0.5, "rgba(13,13,16,0)");
      g.addColorStop(0.92, "rgba(13,13,16,0)");
      g.addColorStop(1, "rgba(13,13,16,0.6)");
      ctx.fillStyle = g;
      ctx.fillRect(0, 0, w, h);
    }

    // the words, where they're sung (from the song's vocals)
    const ly = lyricsNow(id);
    if (ly?.state === "ready" && ly.words.length) {
      const dpr = window.devicePixelRatio || 1;
      const fs = 11 * dpr;
      ctx.font = `600 ${fs}px system-ui, -apple-system, sans-serif`;
      ctx.textAlign = "left";
      const y = h - 6 * dpr;
      const t1 = t0 + span;
      let lastEnd = -1e9;
      for (const [word, s, e] of ly.words) {
        if (e < t0 - 1) continue;
        if (s > t1) break;
        const tw = ctx.measureText(word).width;
        const x = Math.max((s - t0) / secPerPx, lastEnd + 4 * dpr);
        if (x > w) break;
        const now = pos >= s && pos < e + 0.05;
        ctx.fillStyle = "rgba(13,13,16,0.72)";
        ctx.fillRect(x - 2 * dpr, y - fs, tw + 4 * dpr, fs + 4 * dpr);
        ctx.fillStyle = now ? "#5eead4" : s < pos ? "rgba(237,237,239,0.45)" : THEME.text;
        ctx.fillText(word, x, y);
        lastEnd = x + tw;
      }
    }

    // the mix point the DJ placed
    const mp = pointOn(deck, id);
    if (an && mp) drawFlag(ctx, (barTime(an, mp.bar) - t0) / secPerPx, h, window.devicePixelRatio || 1);

    // playhead: a soft glow around a thin white line
    const dprP = window.devicePixelRatio || 1;
    const glow = ctx.createLinearGradient(w / 2 - 10 * dprP, 0, w / 2 + 10 * dprP, 0);
    glow.addColorStop(0, "rgba(255,255,255,0)");
    glow.addColorStop(0.5, "rgba(255,255,255,0.14)");
    glow.addColorStop(1, "rgba(255,255,255,0)");
    ctx.fillStyle = glow;
    ctx.fillRect(w / 2 - 10 * dprP, 0, 20 * dprP, h);
    ctx.fillStyle = "#ffffff";
    ctx.fillRect(Math.floor(w / 2 - dprP / 2), 0, Math.max(1, Math.round(dprP * 1.5)), h);
    ctx.fillStyle = THEME.deck[deck];
    ctx.beginPath();
    ctx.arc(w / 2, 0, 5 * dprP, 0, Math.PI);
    ctx.fill();
  });
  return <canvas ref={ref} className="scroll-wave" />;
}

/** The flag of a placed mix point. */
function drawFlag(ctx: CanvasRenderingContext2D, at: number, h: number, dpr: number) {
  const x = Math.round(at);
  ctx.fillStyle = THEME.amber;
  ctx.fillRect(x, 0, Math.max(2, Math.round(1.5 * dpr)), h);
  ctx.beginPath();
  ctx.moveTo(x, 0);
  ctx.lineTo(x + 13 * dpr, 5 * dpr);
  ctx.lineTo(x, 10 * dpr);
  ctx.closePath();
  ctx.fill();
}

/** Zoom of a deck's waveform: 1 = the whole song. Read by the canvas loop every frame. */
type View = { zoom: number; v0: number; touched: number };

const TEXT_BG = THEME.bg;

/** A deck's waveform with its lyrics underneath, on the same timeline: zoom in (pinch,
 *  scroll, +) to read every word where it's sung, out (−, Fit) to see the whole song. Click
 *  to jump; double-click the lyrics to loop that line. Follows the playhead while zoomed. */
const fmtClock = (t: number) => `${Math.floor(t / 60)}:${String(Math.floor(t % 60)).padStart(2, "0")}`;

export function OverviewWave({ deck }: { deck: number }) {
  const view = useRef<View>({ zoom: 1, v0: 0, touched: 0 });
  const [zoomLbl, setZoomLbl] = useState(1);
  const [memMenu, setMemMenu] = useState<{ i: number; x: number; y: number; name: string } | null>(null);
  const wrap = useRef<HTMLDivElement>(null);
  const lastTrack = useRef<number | null>(null);
  // dragging a loop / part edge: the edges being shown (seconds), until the engine has them
  const drag = useRef<{ edge: 0 | 1; s: number; e: number; sent: number; hold: number } | null>(null);
  const hover = useRef(false);
  const empty = useStore((s) => !s.ui?.engine.decks[deck].track_id);
  // hover readout: time and bar under the pointer (moved directly, no re-render)
  const tip = useRef<HTMLDivElement>(null);
  const showTip = (clientX: number) => {
    const el = tip.current;
    const p = timeAt(clientX);
    if (!el) return;
    if (!p) return void (el.style.opacity = "0");
    const t = Math.max(0, Math.min(p.d.duration, p.t));
    const an = getAnalysis(p.d.track_id);
    const bar = an ? Math.floor(((t - an.first_beat) * an.bpm) / 240) + 1 : null;
    el.textContent = `${fmtClock(t)}${bar != null && bar > 0 ? ` · bar ${bar}` : ""}`;
    el.style.left = `${clientX - p.r.left}px`;
    el.style.opacity = "1";
  };
  const noClick = useRef(false);
  const placing = useMixPoint((s) => s.placing === deck);
  useEffect(() => {
    if (!placing) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && useMixPoint.setState({ placing: null });
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [placing]);
  /** Put the mix point under the pointer; on the lyrics, where that line ends. */
  const place = (clientX: number, clientY: number) => {
    const p = timeAt(clientX);
    if (!p) return;
    const line = clientY - p.r.top >= p.r.height - 20 ? lineAt(p.d.track_id, p.t) : null;
    placeMixPoint(deck, line ? { lineEnd: line.e, line: line.text } : { t: p.t }, clientX, clientY);
  };

  const ref = useCanvasLoop((ctx, w, h) => {
    const ui = useStore.getState().ui;
    ctx.clearRect(0, 0, w, h);
    const d = ui?.engine.decks[deck];
    const id = d?.track_id ?? null;
    if (id !== lastTrack.current) {
      lastTrack.current = id;
      view.current = { zoom: 1, v0: 0, touched: 0 };
      setZoomLbl(1);
    }
    const wf = getWaveform(id);
    const an = getAnalysis(id);
    if (!d || id == null) return;
    const dpr = window.devicePixelRatio || 1;
    const dur = d.duration || an?.duration || 1;
    const pos = livePos(deck);
    const v = view.current;
    const span = dur / v.zoom;
    // follow the playhead while zoomed (unless you've just scrolled the view yourself)
    if (v.zoom > 1 && Date.now() - v.touched > 4000 && (d.playing || pos < v.v0 || pos > v.v0 + span)) {
      v.v0 = pos - span * 0.3;
    }
    v.v0 = Math.max(0, Math.min(dur - span, v.v0));
    const v0 = v.v0;
    const X = (t: number) => ((t - v0) / span) * w;

    const textH = Math.round(20 * dpr);
    const stripH = Math.round(5 * dpr);
    const wh = h - textH - stripH - Math.round(2 * dpr);
    const mid = wh / 2;

    if (wf) {
      const layers: [Uint8Array, string, number][] = [
        [wf.low, THEME.bands[deck][0], 1],
        [wf.mid, THEME.bands[deck][1], 0.8],
        [wf.high, THEME.bands[deck][2], 0.5],
      ];
      const step = Math.max(1, Math.round(dpr));
      for (const [arr, color, scale] of layers) {
        ctx.beginPath();
        for (let x = 0; x < w; x += step) {
          const t = v0 + (x / w) * span;
          const i0 = Math.floor(t * wf.fps);
          const i1 = Math.max(i0 + 1, Math.floor((t + (step / w) * span) * wf.fps));
          let m = 0;
          for (let i = Math.max(0, i0); i < Math.min(arr.length, i1); i++) m = Math.max(m, arr[i]);
          if (!m) continue;
          const hh = (m / 255) * mid * scale;
          ctx.rect(x, mid - hh, step, hh * 2);
        }
        ctx.fillStyle = color;
        ctx.fill();
      }
      ctx.fillStyle = "rgba(13,13,16,0.55)";
      ctx.fillRect(0, 0, Math.max(0, X(pos)), wh);
    } else {
      // still decoding: a soft shimmer where the waveform will be
      const phase = (performance.now() / 1200) % 1;
      const g = ctx.createLinearGradient(0, 0, w, 0);
      const c = THEME.bands[deck][1];
      g.addColorStop(Math.max(0, phase - 0.25), "rgba(255,255,255,0.03)");
      g.addColorStop(phase, c + "40");
      g.addColorStop(Math.min(1, phase + 0.25), "rgba(255,255,255,0.03)");
      ctx.fillStyle = g;
      const bw = Math.round(3 * dpr);
      for (let x = 0; x < w; x += bw * 2) {
        const hh = mid * (0.25 + 0.2 * Math.sin(x * 0.013) * Math.sin(x * 0.0041));
        ctx.fillRect(x, mid - hh, bw, hh * 2);
      }
    }
    if (an) {
      const barSec = (4 * 60) / an.bpm;
      // bar lines once they're far enough apart to mean something
      if ((barSec / span) * w > 14 * dpr) {
        for (let k = Math.max(0, Math.floor((v0 - an.first_beat) / barSec)); ; k++) {
          const t = an.first_beat + k * barSec;
          if (t > v0 + span) break;
          ctx.fillStyle = k % 8 === 0 ? "rgba(255,255,255,0.28)" : "rgba(255,255,255,0.1)";
          ctx.fillRect(Math.round(X(t)), 0, 1, wh);
        }
      }
      for (const s of an.sections) {
        const x0 = X(an.first_beat + s.start_bar * barSec);
        const x1 = X(an.first_beat + s.end_bar * barSec);
        if (x1 < 0 || x0 > w) continue;
        ctx.fillStyle = SECTION_COLORS[s.kind] ?? "#444";
        ctx.fillRect(x0, wh + 1, Math.max(1, x1 - x0 - 1), stripH);
      }
      const dr = drag.current;
      const lp = loopOf(d);
      const reg = dr ? [dr.s, dr.e] : lp && [lp.s, lp.e]; // while dragging: where you're dragging to
      if (d.loop_in != null && !d.mloop_on) {
        ctx.fillStyle = "#ff9f1a";
        ctx.fillRect(X(d.loop_in), 0, 2 * dpr, wh);
      }
      if (reg && lp) {
        const x0 = X(reg[0]);
        const x1 = X(reg[1]);
        if (lp.on) {
          ctx.fillStyle = "rgba(13,13,16,0.55)";
          ctx.fillRect(0, 0, Math.max(0, x0), wh);
          ctx.fillRect(x1, 0, Math.max(0, w - x1), wh);
        }
        if (lp.kind === "manual") {
          ctx.fillStyle = lp.on ? "rgba(255,159,26,0.16)" : "rgba(160,160,170,0.10)";
          ctx.fillRect(x0, 0, x1 - x0, wh);
        }
        const col = lp.kind === "manual" ? (lp.on ? "#ff9f1a" : "#8a8f98") : d.repeat ? "#3ddc84" : "#ffe14d";
        ctx.fillStyle = col;
        ctx.fillRect(x0, 0, 2 * dpr, wh);
        ctx.fillRect(x1 - 2 * dpr, 0, 2 * dpr, wh);
        // grab handles: you can drag the edges
        const hw = 7 * dpr;
        const hh = 14 * dpr;
        ctx.fillRect(x0, 0, hw, hh);
        ctx.fillRect(x1 - hw, 0, hw, hh);
        ctx.fillStyle = "rgba(0,0,0,0.55)";
        for (const hx of [x0 + 2.5 * dpr, x1 - hw + 2.5 * dpr]) {
          ctx.fillRect(hx, 3 * dpr, 1 * dpr, hh - 6 * dpr);
          ctx.fillRect(hx + 2 * dpr, 3 * dpr, 1 * dpr, hh - 6 * dpr);
        }
        if (dr || hover.current) {
          const bars = (reg[1] - reg[0]) / barSec;
          const txt = bars < 0.25 ? `${fmtBeats(Math.round(bars * 4 * 32) / 32)} beat` : bars >= 1 && Math.abs(bars - Math.round(bars)) < 0.01 ? `${Math.round(bars)} bar${Math.round(bars) === 1 ? "" : "s"}` : `${Math.round(bars * 4)} beat${Math.round(bars * 4) === 1 ? "" : "s"}`;
          ctx.font = `600 ${11 * dpr}px system-ui, sans-serif`;
          ctx.textBaseline = "top";
          ctx.textAlign = "center";
          const cx = Math.min(w - 30 * dpr, Math.max(30 * dpr, (x0 + x1) / 2));
          const tw = ctx.measureText(txt).width + 10 * dpr;
          ctx.fillStyle = "rgba(13,13,16,0.85)";
          ctx.fillRect(cx - tw / 2, 3 * dpr, tw, 16 * dpr);
          ctx.fillStyle = col;
          ctx.fillText(txt, cx, 5 * dpr);
        }
      }
      // hot cues (flags with their letter) and memory cues (red marks underneath)
      const cues = d.track_id != null ? useCues.getState().byId[d.track_id] : undefined;
      if (cues) {
        ctx.font = `700 ${9 * dpr}px system-ui, sans-serif`;
        ctx.textBaseline = "top";
        ctx.textAlign = "left";
        cues.hot.forEach((t, k) => {
          if (t == null) return;
          const x = X(t);
          if (x < -12 * dpr || x > w) return;
          const col = cues.colors?.[k] ?? HOT_COLORS[k];
          ctx.fillStyle = col;
          ctx.fillRect(Math.round(x), 0, Math.max(1, dpr), wh);
          ctx.fillRect(Math.round(x), 0, 11 * dpr, 11 * dpr);
          ctx.fillStyle = "#111";
          ctx.fillText(String.fromCharCode(65 + k), x + 2.5 * dpr, 1.5 * dpr);
        });
        for (const m of cues.memory ?? []) {
          const x = X(m.t);
          if (x < -6 * dpr || x > w + 6 * dpr) continue;
          ctx.fillStyle = m.color ?? "#ff3b3b";
          ctx.beginPath();
          ctx.moveTo(x - 5 * dpr, wh);
          ctx.lineTo(x + 5 * dpr, wh);
          ctx.lineTo(x, wh - 7 * dpr);
          ctx.closePath();
          ctx.fill();
        }
      }
      const tr = ui!.engine.transition;
      if (tr && tr.from_deck === deck) {
        const s = an.first_beat + (tr.trigger_beat * 60) / an.bpm;
        const e = s + (tr.length_beats * 60) / an.bpm;
        ctx.fillStyle = "rgba(251,191,36,0.35)";
        ctx.fillRect(X(s), 0, Math.max(2, X(e) - X(s)), wh);
      }
    }

    const mp = pointOn(deck, id);
    if (an && mp) drawFlag(ctx, X(barTime(an, mp.bar)), wh, dpr);

    // the lyrics, on the same timeline
    const ty = h - textH;
    ctx.fillStyle = TEXT_BG;
    ctx.fillRect(0, ty, w, textH);
    const ly = lyricsNow(id);
    const fs = 11 * dpr;
    ctx.font = `500 ${fs}px system-ui, -apple-system, sans-serif`;
    ctx.textAlign = "left";
    ctx.textBaseline = "middle";
    const yy = ty + textH / 2;
    if (ly?.state === "ready") {
      const lines = ly.lines;
      const space = ctx.measureText(" ").width;
      for (let k = 0; k < lines.length; k++) {
        const l = lines[k];
        const next = lines[k + 1];
        if (l.e < v0 - 30 || l.s > v0 + span) continue;
        const x0 = X(l.s);
        const limit = Math.min(w, next ? X(next.s) - 6 * dpr : w);
        if (limit < 0 || limit - Math.max(0, x0) < 4 * dpr) continue;
        const sung = pos >= l.s - 0.1 && pos < l.e + 0.3;
        const past = pos >= l.e + 0.3;
        const fits = ctx.measureText(l.text).width <= (X(l.e) - x0) * 1.15 + 20 * dpr;
        // a tick where each line starts
        ctx.fillStyle = sung ? "#5eead4" : "rgba(94,234,212,0.45)";
        ctx.fillRect(Math.round(x0), ty + 3 * dpr, Math.max(1, Math.round(dpr)), textH - 6 * dpr);
        ctx.save();
        ctx.beginPath();
        ctx.rect(Math.max(0, x0), ty, limit - Math.max(0, x0), textH);
        ctx.clip();
        if (fits && l.w1 > l.w0) {
          // zoomed in: every word where it's sung
          let lastEnd = -1e9;
          for (let i = l.w0; i < l.w1 && i < ly.words.length; i++) {
            const [word, s, e] = ly.words[i];
            const tw = ctx.measureText(word).width;
            const x = Math.max(X(s) + 3 * dpr, lastEnd + space);
            ctx.fillStyle = pos >= s && pos < e + 0.05 ? "#5eead4" : s < pos ? "rgba(237,237,239,0.45)" : THEME.text;
            ctx.fillText(word, x, yy);
            lastEnd = x + tw;
          }
        } else {
          // zoomed out: the line from where it starts, as far as the next one
          ctx.fillStyle = sung ? "#ffffff" : past ? "rgba(237,237,239,0.45)" : "#c3c9d0";
          ctx.fillText(l.text, x0 + 3 * dpr, yy);
          const tw = ctx.measureText(l.text).width;
          if (x0 + 3 * dpr + tw > limit) {
            const g = ctx.createLinearGradient(limit - 18 * dpr, 0, limit, 0);
            g.addColorStop(0, "rgba(13,13,16,0)");
            g.addColorStop(1, TEXT_BG);
            ctx.fillStyle = g;
            ctx.fillRect(limit - 18 * dpr, ty, 18 * dpr, textH);
          }
        }
        ctx.restore();
      }
      if (!lines.length) {
        ctx.fillStyle = THEME.dim;
        ctx.fillText("no singing in this song", 6 * dpr, yy);
      }
    } else if (ly?.state === "working") {
      ctx.fillStyle = THEME.dim;
      ctx.fillText("finding the lyrics…", 6 * dpr, yy);
    } else if (ly?.state === "error") {
      ctx.fillStyle = THEME.dim;
      ctx.fillText("lyrics unavailable", 6 * dpr, yy);
    }

    const ds = useStore.getState().ui?.engine.decks[deck];
    if (ds?.slip_pos != null) {
      // slip: where the song would be — it carries on from there
      ctx.fillStyle = "rgba(77,163,255,0.85)";
      ctx.fillRect(Math.floor(X(ds.slip_pos)), 0, 2 * Math.max(1, Math.round(dpr / 1.5)), h);
    }
    ctx.fillStyle = "#fff";
    const px = Math.floor(X(pos));
    if (px >= -2 && px <= w) ctx.fillRect(px, 0, 2 * Math.max(1, Math.round(dpr / 1.5)), h);
  });

  const timeAt = (clientX: number) => {
    const d = useStore.getState().ui?.engine.decks[deck];
    const c = ref.current;
    if (!d?.track_id || !c) return null;
    const r = c.getBoundingClientRect();
    const span = d.duration / view.current.zoom;
    return { t: view.current.v0 + ((clientX - r.left) / r.width) * span, d, r };
  };

  const zoomBy = (f: number, anchorClientX?: number) => {
    const d = useStore.getState().ui?.engine.decks[deck];
    const c = ref.current;
    if (!d?.track_id || !c) return;
    const v = view.current;
    const dur = d.duration || 1;
    const r = c.getBoundingClientRect();
    const span = dur / v.zoom;
    const pos = livePos(deck);
    // keep the time under the pointer (or the playhead, if it's in view) where it is
    let fx: number;
    if (anchorClientX != null) fx = (anchorClientX - r.left) / r.width;
    else fx = pos >= v.v0 && pos <= v.v0 + span ? (pos - v.v0) / span : 0.5;
    const tc = v.v0 + fx * span;
    const zoom = Math.max(1, Math.min(dur / 3, v.zoom * f)); // down to ~3 s across
    const ns = dur / zoom;
    v.zoom = zoom;
    v.v0 = tc - fx * ns;
    if (anchorClientX != null) v.touched = Date.now();
    setZoomLbl(zoom);
  };

  // wheel / trackpad: vertical scroll or pinch zooms, sideways scroll pans
  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      const d = useStore.getState().ui?.engine.decks[deck];
      if (!d?.track_id) return;
      e.preventDefault();
      if (Math.abs(e.deltaX) > Math.abs(e.deltaY) || e.shiftKey) {
        const c = ref.current!;
        const v = view.current;
        const span = d.duration / v.zoom;
        v.v0 += ((e.shiftKey ? e.deltaY : e.deltaX) / c.clientWidth) * span;
        v.touched = Date.now();
      } else {
        zoomBy(Math.exp(-e.deltaY * (e.ctrlKey ? 0.02 : 0.004)), e.clientX);
      }
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [deck]);

  /** The loop / part edge under the pointer (within a few pixels), if any. */
  const edgeAt = (clientX: number): 0 | 1 | null => {
    const d = useStore.getState().ui?.engine.decks[deck];
    const c = ref.current;
    const lp = d && loopOf(d);
    if (!lp || !c) return null;
    const r = c.getBoundingClientRect();
    const span = d.duration / view.current.zoom;
    const X = (t: number) => r.left + ((t - view.current.v0) / span) * r.width;
    const [a, b] = [Math.abs(clientX - X(lp.s) - 3), Math.abs(clientX - X(lp.e) + 3)];
    if (Math.min(a, b) > 8) return null;
    return a <= b ? 0 : 1;
  };
  const snapBeat = (t: number) => {
    const d = useStore.getState().ui?.engine.decks[deck];
    const an = getAnalysis(d?.track_id ?? null);
    if (!an) return t;
    const beat = 60 / an.bpm;
    return an.first_beat + Math.round((t - an.first_beat) / beat) * beat;
  };
  const send = (final: boolean) => {
    const g = drag.current;
    if (!g) return;
    const now = Date.now();
    if (!final && now - g.sent < 60) return;
    g.sent = now;
    api.setLoopRegion(deck, g.s, g.e).catch((er) => toast(String(er)));
  };
  const onPointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (placing || e.button !== 0) return;
    const edge = edgeAt(e.clientX);
    const d = useStore.getState().ui?.engine.decks[deck];
    const lp = d && loopOf(d);
    if (edge == null || !lp) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { edge, s: lp.s, e: lp.e, sent: 0, hold: 0 };
    view.current.touched = Date.now();
  };
  const onPointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const g = drag.current;
    if (!g || g.hold) {
      showTip(e.clientX);
      const on = edgeAt(e.clientX) != null;
      hover.current = on;
      e.currentTarget.style.cursor = placing ? "crosshair" : on ? "ew-resize" : "pointer";
      return;
    }
    const p = timeAt(e.clientX);
    const an = getAnalysis(p?.d.track_id ?? null);
    if (!p || !an) return;
    const beat = 60 / an.bpm;
    const t = snapBeat(Math.max(0, Math.min(p.d.duration, p.t)));
    if (g.edge === 0) g.s = Math.min(t, g.e - beat);
    else g.e = Math.max(t, g.s + beat);
    view.current.touched = Date.now();
    send(false);
  };
  const onPointerUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const g = drag.current;
    if (!g || g.hold) return;
    e.currentTarget.releasePointerCapture(e.pointerId);
    send(true);
    noClick.current = true;
    g.hold = Date.now() + 400; // show the new edges until the engine reports them
    setTimeout(() => {
      if (drag.current === g) drag.current = null;
    }, 400);
  };

  const onClick = (e: React.MouseEvent<HTMLCanvasElement>) => {
    if (noClick.current) {
      noClick.current = false;
      return;
    }
    if (placing) return place(e.clientX, e.clientY);
    const p = timeAt(e.clientX);
    if (p) api.seek(deck, Math.max(0, Math.min(p.d.duration, p.t)));
  };
  const onDoubleClick = (e: React.MouseEvent<HTMLCanvasElement>) => {
    const p = timeAt(e.clientX);
    if (!p) return;
    // only on the lyrics band: loop the line there
    if (e.clientY - p.r.top < p.r.height - 20) return;
    const ly = lyricsNow(p.d.track_id);
    const song = songOf(p.d.track_id);
    if (!ly || ly.state !== "ready" || song == null) return;
    const l = ly.lines.find((x, k) => p.t >= x.s - 0.2 && p.t < (ly.lines[k + 1]?.s ?? x.e + 2));
    if (!l) return;
    api
      .lyricLoop({ deck, trackId: song, startSec: l.s, endSec: l.e })
      .then((m) => toast(m, { label: "Leave loop", run: () => api.exitLoop(deck) }, 7000))
      .catch((er) => toast(String(er)));
  };

  return (
    <div className="deck-wave" ref={wrap}>
      {empty && (
        <button className="deck-empty" onClick={() => usePalette.setState({ open: true, deck })} title="Find a song">
          <Icon name="plus" size={15} />
          <span>Drop a song here</span>
          <kbd>⌘K</kbd>
        </button>
      )}
      <canvas
        ref={ref}
        className="overview-wave"
        onClick={onClick}
        onDoubleClick={onDoubleClick}
        onContextMenu={(e) => {
          // a memory cue under the pointer: rename / delete it; anywhere else: mix out here
          const p = timeAt(e.clientX);
          if (!p || p.d.track_id == null) return;
          const mem = useCues.getState().byId[p.d.track_id]?.memory ?? [];
          const span = p.d.duration / view.current.zoom;
          const px = (t: number) => p.r.left + ((t - view.current.v0) / span) * p.r.width;
          const i = mem.findIndex((m) => Math.abs(px(m.t) - e.clientX) < 7);
          e.preventDefault();
          if (i < 0) return place(e.clientX, e.clientY);
          setMemMenu({ i, x: e.clientX, y: e.clientY, name: mem[i].name });
        }}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerLeave={() => {
          hover.current = false;
          if (tip.current) tip.current.style.opacity = "0";
        }}
      />
      <div className="wave-tip" ref={tip} />
      {memMenu && (
        <Popover x={memMenu.x} y={memMenu.y} width={240} onClose={() => setMemMenu(null)}>
          <div className="sm-title">
            <b>Memory cue</b>
          </div>
          <input
            className="cue-name"
            autoFocus
            placeholder="Name"
            defaultValue={memMenu.name}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                const tid = useStore.getState().ui?.engine.decks[deck].track_id;
                api.memoryCue(deck, "rename", memMenu.i, (e.target as HTMLInputElement).value).then((c) => tid != null && useCues.setState((s) => ({ byId: { ...s.byId, [tid]: c } })));
                setMemMenu(null);
              }
            }}
          />
          <button
            onClick={() => {
              api.memoryCue(deck, "jump", memMenu.i);
              setMemMenu(null);
            }}
          >
            <Icon name="play" />
            Jump here
          </button>
          <button
            onClick={() => {
              const tid = useStore.getState().ui?.engine.decks[deck].track_id;
              api.memoryCue(deck, "delete", memMenu.i).then((c) => tid != null && useCues.setState((s) => ({ byId: { ...s.byId, [tid]: c } })));
              setMemMenu(null);
            }}
          >
            <Icon name="trash" />
            Delete
          </button>
        </Popover>
      )}
      <div className={`wave-zoom ${placing ? "placing" : ""}`} onPointerDown={(e) => e.stopPropagation()}>
        <button
          className={placing ? "on" : ""}
          onClick={() => useMixPoint.setState({ placing: placing ? null : deck })}
          title="Choose where to mix out: click the waveform, or a lyric to wait for its end (or right-click)"
        >
          <Icon name="flag" size={12} />
        </button>
        <button onClick={() => zoomBy(1 / 2)} disabled={zoomLbl <= 1} title="Zoom out">
          <Icon name="minus" size={12} />
        </button>
        <button onClick={() => zoomBy(2)} title="Zoom in (or scroll / pinch on the waveform)">
          <Icon name="plus" size={12} />
        </button>
        <button
          onClick={() => {
            view.current = { zoom: 1, v0: 0, touched: 0 };
            setZoomLbl(1);
          }}
          disabled={zoomLbl <= 1}
          title="Whole song"
        >
          Fit
        </button>
      </div>
    </div>
  );
}
