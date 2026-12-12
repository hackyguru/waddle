import { useEffect, useRef, useState } from "react";
import { api, fmtTime, getAnalysis, getWaveform, sectionLabels, SECTION_COLORS, toast, useStore } from "../lib/api";
import { useCanvasLoop } from "./Waveforms";

type Sel = { start: number; end: number; label: string | null } | null;

/** Pick a bar-aligned segment of a track (or the whole track) and queue it on a deck. */
export function SegmentPicker() {
  const trackId = useStore((s) => s.segTrack);
  const edit = useStore((s) => s.segEdit);
  const track = useStore((s) => (s.segTrack != null ? s.byId.get(s.segTrack) : undefined));
  const [sel, setSel] = useState<Sel>(null);
  const [fade, setFade] = useState(4);
  const [, force] = useState(0);
  const selRef = useRef<Sel>(null);
  selRef.current = sel;
  const drag = useRef<{ anchor: number; moved: boolean } | null>(null);
  const hover = useRef<number | null>(null);

  const an = getAnalysis(trackId);
  // analysis arrives async: re-render once it's there
  useEffect(() => {
    if (trackId == null || an) return;
    const i = setInterval(() => force((x) => x + 1), 100);
    return () => clearInterval(i);
  }, [trackId, an]);
  useEffect(() => {
    if (edit?.item.start_bar != null && edit.item.end_bar != null) setSel({ start: edit.item.start_bar, end: edit.item.end_bar, label: edit.item.label });
    else setSel(null);
    setFade(edit?.item.fade_bars ?? 4);
  }, [trackId, edit]);

  const close = () => useStore.setState({ segTrack: null, segEdit: null });
  useEffect(() => {
    if (trackId == null) return;
    const k = (e: KeyboardEvent) => e.key === "Escape" && close();
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, [trackId]);

  const bars = an?.bars ?? 0;
  const labels = an ? sectionLabels(an.sections) : [];
  const barSec = an ? 240 / an.bpm : 0;
  const t0 = an?.first_beat ?? 0;
  const dur = an?.duration ?? track?.duration ?? 1;

  const ref = useCanvasLoop((ctx, w, h) => {
    ctx.clearRect(0, 0, w, h);
    if (trackId == null) return;
    const wf = getWaveform(trackId);
    const a = getAnalysis(trackId);
    const dpr = window.devicePixelRatio || 1;
    const stripH = 16 * dpr;
    const rulerH = 14 * dpr;
    const wh = h - stripH - rulerH;
    const mid = rulerH + wh / 2;
    const xOf = (sec: number) => (sec / dur) * w;
    if (wf) {
      const n = wf.low.length;
      const per = n / w;
      for (const [arr, color, scale] of [
        [wf.low, "#2f6bff", 1],
        [wf.mid, "#ffab3d", 0.8],
        [wf.high, "#f4f1ea", 0.5],
      ] as [Uint8Array, string, number][]) {
        ctx.beginPath();
        for (let x = 0; x < w; x++) {
          let v = 0;
          for (let i = Math.floor(x * per); i < Math.floor((x + 1) * per) && i < n; i++) v = Math.max(v, arr[i]);
          const hh = (v / 255) * (wh / 2) * scale;
          ctx.rect(x, mid - hh, 1, hh * 2);
        }
        ctx.fillStyle = color;
        ctx.fill();
      }
    }
    if (!a) return;
    const bs = 240 / a.bpm;
    // ruler: every 8 bars
    ctx.font = `${9 * dpr}px ui-monospace, monospace`;
    ctx.textAlign = "left";
    for (let b = 0; b <= a.bars; b += 8) {
      const x = xOf(a.first_beat + b * bs);
      ctx.fillStyle = b % 32 === 0 ? "rgba(255,255,255,0.35)" : "rgba(255,255,255,0.12)";
      ctx.fillRect(Math.round(x), rulerH, 1, wh);
      if (b % 16 === 0) {
        ctx.fillStyle = "#7d8590";
        ctx.fillText(String(b + 1), x + 3, 10 * dpr);
      }
    }
    // sections
    a.sections.forEach((s) => {
      const x0 = xOf(a.first_beat + s.start_bar * bs);
      const x1 = xOf(a.first_beat + s.end_bar * bs);
      ctx.fillStyle = SECTION_COLORS[s.kind] ?? "#444";
      ctx.fillRect(x0, h - stripH, Math.max(1, x1 - x0 - 1), stripH);
    });
    // hover bar
    if (hover.current != null && !drag.current) {
      const x = xOf(a.first_beat + hover.current * bs);
      ctx.fillStyle = "rgba(255,255,255,0.5)";
      ctx.fillRect(x, rulerH, 1, wh);
    }
    // selection
    const s = selRef.current;
    if (s) {
      const x0 = xOf(a.first_beat + s.start * bs);
      const x1 = xOf(a.first_beat + s.end * bs);
      ctx.fillStyle = "rgba(8,9,11,0.6)";
      ctx.fillRect(0, rulerH, x0, wh);
      ctx.fillRect(x1, rulerH, w - x1, wh);
      ctx.fillStyle = "rgba(255,225,77,0.12)";
      ctx.fillRect(x0, rulerH, x1 - x0, wh);
      ctx.fillStyle = "#ffe14d";
      ctx.fillRect(x0, rulerH, 2 * dpr, wh);
      ctx.fillRect(x1 - 2 * dpr, rulerH, 2 * dpr, wh);
    }
  });

  if (trackId == null) return null;

  const barAt = (e: React.PointerEvent<HTMLCanvasElement>, round: (x: number) => number, fine: boolean) => {
    const r = e.currentTarget.getBoundingClientRect();
    const sec = ((e.clientX - r.left) / r.width) * dur;
    const raw = (sec - t0) / barSec;
    const snap = fine ? 1 : 4;
    return Math.max(0, Math.min(bars, round(raw / snap) * snap));
  };
  const sectionAt = (bar: number) => an?.sections.findIndex((s) => bar >= s.start_bar && bar < s.end_bar) ?? -1;

  const add = async (deck: number) => {
    try {
      const o = { startBar: sel?.start ?? null, endBar: sel?.end ?? null, label: sel?.label ?? null, fadeBars: fade };
      if (edit) {
        const q = useStore.getState().ui?.deck_queues[edit.deck] ?? [];
        const at = Math.max(0, q.findIndex((x) => x.uid === edit.item.uid));
        await api.deckQueueRemove(edit.deck, edit.item.uid).catch(() => {});
        await api.deckQueueAdd(deck, trackId, { ...o, at: deck === edit.deck ? at : null });
        toast(`Updated deck ${deck + 1} queue`);
      } else {
        toast(await api.deckQueueAdd(deck, trackId, o));
      }
      close();
    } catch (e) {
      toast(String(e));
    }
  };

  const selBars = sel ? sel.end - sel.start : bars;
  const selSecs = selBars * barSec;

  return (
    <div className="modal-bg" onClick={close}>
      <div className="modal seg-modal" onClick={(e) => e.stopPropagation()}>
        <div className="modal-title">
          ✂ {track?.title}
          <span className="dim small"> {track?.artist}</span>
        </div>
        <div className="dim small">
          Drag across the waveform to pick bars (snaps to 4 bars, hold ⌥ for single bars), or click a section. The segment is beat-matched to
          the other deck and blends in on the bar.
        </div>
        <canvas
          ref={ref}
          className="seg-wave"
          onPointerDown={(e) => {
            if (!an) return;
            e.currentTarget.setPointerCapture(e.pointerId);
            const b = barAt(e, Math.floor, e.altKey);
            drag.current = { anchor: b, moved: false };
          }}
          onPointerMove={(e) => {
            if (!an) return;
            hover.current = barAt(e, Math.floor, true);
            const d = drag.current;
            if (!d) return;
            const b = barAt(e, Math.round, e.altKey);
            if (b !== d.anchor) {
              d.moved = true;
              setSel({ start: Math.min(d.anchor, b), end: Math.max(d.anchor, b), label: null });
            }
          }}
          onPointerUp={(e) => {
            const d = drag.current;
            drag.current = null;
            if (!an || !d || d.moved) return;
            const i = sectionAt(barAt(e, (x) => x, true));
            if (i >= 0) setSel({ start: an.sections[i].start_bar, end: an.sections[i].end_bar, label: labels[i] });
          }}
          onPointerLeave={() => (hover.current = null)}
        />
        <div className="seg-chips">
          <button className={`chip ${sel == null ? "on" : ""}`} onClick={() => setSel(null)}>
            Whole track
          </button>
          {an?.sections.map((s, i) => (
            <button
              key={i}
              className={`chip ${sel && sel.start === s.start_bar && sel.end === s.end_bar ? "on" : ""}`}
              style={{ borderColor: SECTION_COLORS[s.kind] }}
              onClick={() => setSel({ start: s.start_bar, end: s.end_bar, label: labels[i] })}
            >
              {labels[i]} <span className="dim">{s.start_bar + 1}–{s.end_bar}</span>
            </button>
          ))}
        </div>
        <div className="seg-info">
          <span>
            {sel ? `Bars ${sel.start + 1}–${sel.end}` : "Whole track"} · {selBars} bars · {fmtTime(selSecs)}
            {an && ` at ${an.bpm.toFixed(1)} BPM`}
          </span>
          <label>
            Blend
            <select value={fade} onChange={(e) => setFade(Number(e.target.value))}>
              {[1, 2, 4, 8, 16].map((b) => (
                <option key={b} value={b}>
                  {b} bar{b > 1 ? "s" : ""}
                </option>
              ))}
            </select>
          </label>
        </div>
        <div className="modal-actions">
          <button className="btn" onClick={close}>
            Cancel
          </button>
          <button className="btn deck-a-btn" disabled={!an} onClick={() => add(0)}>
            {edit ? "Save to" : "Add to"} Deck 1 queue
          </button>
          <button className="btn deck-b-btn" disabled={!an} onClick={() => add(1)}>
            {edit ? "Save to" : "Add to"} Deck 2 queue
          </button>
        </div>
      </div>
    </div>
  );
}
