import { useRef, useState } from "react";
import { create } from "zustand";
import { api, camelotCompatible, Param, shiftCamelot, toast, useStore } from "../lib/api";
import { pointOn, useMixPoint } from "../lib/mixpoint";
import { THEME } from "../lib/theme";
import { Icon, Popover } from "./ui";

/** Seconds until an armed transition fires, from the outgoing deck's beat. */
export function MixCountdown({ bar }: { bar?: number }) {
  const secs = useStore((s) => {
    const e = s.ui?.engine;
    const tr = e?.transition;
    if (!e || !tr || tr.state !== "armed") return null;
    const d = e.decks[tr.from_deck];
    if (!d.playing || d.bpm <= 0) return null;
    return Math.max(0, Math.ceil(((tr.trigger_beat - d.beat) * 60) / d.bpm));
  });
  if (secs == null) return bar != null ? <span className="mix-count">bar {bar}</span> : null;
  const m = Math.floor(secs / 60);
  return (
    <span className={`mix-count ${secs <= 8 ? "soon" : ""}`} title="Until the mix starts">
      {m}:{String(secs % 60).padStart(2, "0")}
    </span>
  );
}

/** The value a control is heading to: the engine echoes changes back ~30×/s, so fast wheel / key
 *  steps add up on what was last sent, not on a prop that hasn't caught up yet. */
function useLive(value: number) {
  const r = useRef({ v: value, t: 0 });
  // after a short pause the engine's value wins again (something else may have moved it)
  if (performance.now() - r.current.t > 250) r.current.v = value;
  return {
    get: () => (performance.now() - r.current.t > 250 ? value : r.current.v),
    set: (v: number) => ((r.current = { v, t: performance.now() }), v),
  };
}

function Knob({
  value,
  min = 0,
  max = 1,
  bipolar = false,
  def = bipolar ? 0 : 1,
  label,
  onChange,
  color,
  ai,
}: {
  ai?: string;
  value: number;
  min?: number;
  max?: number;
  bipolar?: boolean;
  def?: number;
  label: string;
  onChange: (v: number) => void;
  color: string;
}) {
  const drag = useRef<{ y: number; v: number } | null>(null);
  const live = useLive(value);
  const nudge = (dv: number) => onChange(live.set(Math.max(min, Math.min(max, live.get() + dv))));
  const norm = (value - min) / (max - min);
  const a0 = -135;
  const ang = a0 + norm * 270;
  const r = 15;
  const pt = (deg: number) => {
    const rad = ((deg - 90) * Math.PI) / 180;
    return [20 + r * Math.cos(rad), 20 + r * Math.sin(rad)];
  };
  const arc = (from: number, to: number) => {
    const [x0, y0] = pt(from);
    const [x1, y1] = pt(to);
    const large = Math.abs(to - from) > 180 ? 1 : 0;
    const sweep = to > from ? 1 : 0;
    return `M ${x0} ${y0} A ${r} ${r} 0 ${large} ${sweep} ${x1} ${y1}`;
  };
  const center = bipolar ? a0 + ((def - min) / (max - min)) * 270 : a0;
  const killed = min === 0 && value < 0.05;
  return (
    <div
      className="knob"
      data-ai={ai}
      onPointerDown={(e) => {
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { y: e.clientY, v: value };
      }}
      onPointerMove={(e) => {
        if (!drag.current) return;
        const dv = ((drag.current.y - e.clientY) / 150) * (max - min);
        onChange(Math.max(min, Math.min(max, drag.current.v + dv)));
      }}
      onPointerUp={() => (drag.current = null)}
      onPointerCancel={() => (drag.current = null)}
      onDoubleClick={() => onChange(def)}
      // a trackpad / wheel turns it too, and the arrow keys when it has focus
      onWheel={(e) => nudge(-(e.deltaY / 600) * (max - min))}
      onMouseDown={(e) => e.preventDefault() /* a click mustn't take focus: the arrow keys stay with the library */}
      role="slider"
      tabIndex={0}
      aria-label={label}
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuenow={Math.round(value * 100) / 100}
      onKeyDown={(e) => {
        const step = (max - min) * (e.shiftKey ? 0.01 : 0.05);
        if (e.key === "ArrowUp" || e.key === "ArrowRight") nudge(step);
        else if (e.key === "ArrowDown" || e.key === "ArrowLeft") nudge(-step);
        else return;
        e.preventDefault();
      }}
      title={`${label} (double-click to reset)`}
    >
      <svg width="40" height="40" viewBox="0 0 40 40">
        <path d={arc(a0, 135)} stroke="#26262d" strokeWidth="3" fill="none" strokeLinecap="round" />
        {Math.abs(ang - center) > 1 && (
          <path d={arc(Math.min(center, ang), Math.max(center, ang))} stroke={killed ? "#f43f5e" : color} strokeWidth="3" fill="none" strokeLinecap="round" />
        )}
        <circle cx="20" cy="20" r="10.5" fill="#1d1d23" />
        <line x1={20} y1={20} x2={pt(ang)[0] * 0.55 + 20 * 0.45} y2={pt(ang)[1] * 0.55 + 20 * 0.45} stroke="#fafafa" strokeWidth="2" strokeLinecap="round" />
      </svg>
      <div className={`knob-label ${killed ? "kill" : ""}`}>{label}</div>
    </div>
  );
}

const SEGS = 14;
/** Lit segments for a level in dB: 3 dB each up to full scale; the top one only when it goes over. */
function litSegs(db: number): number {
  if (db > 0.5) return SEGS;
  return Math.max(0, Math.min(SEGS - 1, Math.ceil(db / 3 + SEGS - 1)));
}

function Meter({ level }: { level: number }) {
  // jumps up with the music, falls back smoothly (24 dB a second)
  const shown = useRef({ db: -Infinity, t: 0 });
  const now = performance.now();
  const db = level > 0 ? Math.max(20 * Math.log10(level), shown.current.db - ((now - shown.current.t) / 1000) * 24) : -Infinity;
  shown.current = { db, t: now };
  const lit = litSegs(db);
  return (
    <div className="meter">
      {Array.from({ length: SEGS }, (_, i) => {
        const idx = SEGS - 1 - i;
        const color = idx === SEGS - 1 ? "#f87171" : idx >= SEGS - 3 ? "#fbbf24" : "#34d399";
        return <div key={i} className="seg" style={{ background: idx < lit ? color : "#1f1f25" }} />;
      })}
    </div>
  );
}

function VFader({ value, onChange, ai }: { value: number; onChange: (v: number) => void; ai?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  // grabbing the cap drags it from where it is; clicking the track jumps there
  const grab = useRef(0);
  const at = (clientY: number) => {
    const r = ref.current!.getBoundingClientRect();
    return 1 - (clientY - r.top) / r.height;
  };
  const live = useLive(value);
  const set = (v: number) => onChange(live.set(Math.max(0, Math.min(1, v))));
  return (
    <div
      className="vfader"
      data-ai={ai}
      ref={ref}
      role="slider"
      tabIndex={0}
      aria-valuemin={0}
      aria-valuemax={1}
      aria-valuenow={Math.round(value * 100) / 100}
      title="Double-click: full"
      onPointerDown={(e) => {
        e.currentTarget.setPointerCapture(e.pointerId);
        const onCap = (e.target as HTMLElement).classList.contains("vfader-cap");
        grab.current = onCap ? at(e.clientY) - value : 0;
        if (!onCap) set(at(e.clientY));
      }}
      onPointerMove={(e) => e.currentTarget.hasPointerCapture(e.pointerId) && set(at(e.clientY) - grab.current)}
      onDoubleClick={() => set(1)}
      onMouseDown={(e) => e.preventDefault()}
      onKeyDown={(e) => {
        const step = e.shiftKey ? 0.01 : 0.05;
        if (e.key === "ArrowUp" || e.key === "ArrowRight") set(live.get() + step);
        else if (e.key === "ArrowDown" || e.key === "ArrowLeft") set(live.get() - step);
        else return;
        e.preventDefault();
      }}
    >
      <div className="vfader-track" />
      <div className="vfader-cap" style={{ bottom: `calc(${value * 100}% - 6px)` }} />
    </div>
  );
}

function Channel({ deck }: { deck: number }) {
  const d = useStore((s) => s.ui?.engine.decks[deck]);
  if (!d) return null;
  const color = THEME.deck[deck];
  const set = (p: Param) => (v: number) => api.setParam(deck, p, v);
  return (
    <div className="channel">
      <div className="ch-label" style={{ color }}>
        <span className="ch-num" style={{ background: color }}>{deck + 1}</span>
      </div>
      <div className="ch-knobs">
        <Knob ai={`ctl:${deck}:eq_high`} label="High" value={d.eq_high} max={2} bipolar def={1} onChange={set("eq_high")} color={color} />
        <Knob ai={`ctl:${deck}:eq_mid`} label="Mid" value={d.eq_mid} max={2} bipolar def={1} onChange={set("eq_mid")} color={color} />
        <Knob ai={`ctl:${deck}:eq_low`} label="Low" value={d.eq_low} max={2} bipolar def={1} onChange={set("eq_low")} color={color} />
        <Knob ai={`ctl:${deck}:filter`} label="Filter" value={d.filter} min={-1} max={1} bipolar onChange={set("filter")} color={THEME.accent} />
      </div>
      <div className="ch-row">
        <div className={`echo-led ${d.echo > 0.05 ? "on" : ""}`}>Echo</div>
        <button className={`pfl ${d.cue ? "on" : ""}`} onClick={() => api.togglePfl(deck)} title="Headphone cue">
          <Icon name="headphones" size={13} />
        </button>
      </div>
      <div className="fader-row">
        <Meter level={d.level} />
        <VFader ai={`ctl:${deck}:volume`} value={d.volume} onChange={set("volume")} />
      </div>
    </div>
  );
}

/** Do the two loaded songs go together? Keys (after key shift) and the tempo gap, at a glance. */
function MatchRow() {
  const e = useStore((s) => s.ui?.engine);
  const byId = useStore((s) => s.byId);
  if (!e) return null;
  const [a, b] = e.decks;
  if (!a.track_id || !b.track_id || !a.bpm || !b.bpm) return null;
  const ka = byId.get(a.track_id)?.camelot;
  const kb = byId.get(b.track_id)?.camelot;
  // what you hear: key shift, plus the pitch a tempo change drags along when key lock is off
  const heard = (d: typeof a) => (d.semis ? d.semis : d.keylock ? 0 : 12 * Math.log2(d.rate || 1));
  const keyA = ka ? shiftCamelot(ka, Math.round(heard(a))) : null;
  const keyB = kb ? shiftCamelot(kb, Math.round(heard(b))) : null;
  const inKey = keyA && keyB ? camelotCompatible(keyA, keyB) : null;
  // status bpm already includes the tempo change
  const ea = a.bpm;
  const eb = b.bpm;
  // half / double time counts as the same groove
  const ratio = [eb, eb * 2, eb / 2].reduce((best, x) => (Math.abs(x / ea - 1) < Math.abs(best / ea - 1) ? x : best));
  const gap = (ratio / ea - 1) * 100;
  const synced = Math.abs(gap) < 0.05;
  // the deck to change is the one that isn't leading the mix
  const inDeck = 1 - e.master;
  const fixKey = async () => {
    const [kIn, kMaster, semis] = inDeck ? [kb, keyA, heard(b)] : [ka, keyB, heard(a)];
    if (!kIn || !kMaster) return;
    // the smallest extra transpose that lands in key (±3 semitones at most)
    const step = [1, -1, 2, -2, 3, -3].find((x) => camelotCompatible(shiftCamelot(kIn, Math.round(semis) + x), kMaster));
    if (step == null) return toast("No key shift within 3 semitones fits");
    await api.deckPerf(inDeck, "key_shift", Math.round(semis) + step);
    toast(`Deck ${inDeck + 1} shifted ${step > 0 ? "+" : ""}${step} semitone${Math.abs(step) > 1 ? "s" : ""} — now in key`);
  };
  return (
    <div className="match-row">
      {inKey != null && (
        <button
          className={`match ${inKey ? "good" : "bad"}`}
          disabled={inKey}
          onClick={() => fixKey().catch((er) => toast(String(er)))}
          title={inKey ? `${keyA} and ${keyB} mix in key` : `${keyA} and ${keyB} clash — click to key-shift deck ${inDeck + 1} into key`}
        >
          <Icon name={inKey ? "check" : "alert"} size={11} />
          {keyA} · {keyB}
        </button>
      )}
      <button
        className={`match ${synced ? "good" : Math.abs(gap) < 6 ? "" : "bad"}`}
        disabled={synced}
        onClick={() => api.deckSync(inDeck).catch((er) => toast(String(er)))}
        title={synced ? "Tempos match" : `Tempo gap — click to sync deck ${inDeck + 1}`}
      >
        {synced ? <Icon name="check" size={11} /> : null}
        {synced ? "Synced" : `${gap > 0 ? "+" : ""}${gap.toFixed(1)}%`}
      </button>
    </div>
  );
}

/** The kinds of quick transition: [style, name, what it does]. */
export const QUICK_KINDS: [string, string, string][] = [
  ["blend", "Blend", "Long, smooth blend at the right moment"],
  ["bass_swap", "Bass swap", "Punchy: the basses trade on the new drop"],
  ["filter_sweep", "Filter sweep", "The old song filters away as the new one opens up"],
  ["echo_out", "Echo out", "The old song echoes out, the new one drops in"],
  ["brake", "Brake", "Vinyl stop, straight into the new drop"],
  ["cut", "Cut", "Hard cut on the phrase, into the new drop"],
];

const useQuickKind = create<{ kind: string; set: (k: string) => void }>((set) => ({
  kind: localStorage.getItem("waddle.quickKind") ?? "blend",
  set: (kind) => {
    localStorage.setItem("waddle.quickKind", kind);
    set({ kind });
  },
}));

/** One tap: hand the music to the other deck, in the chosen kind of transition. */
export function quickTransition(kind?: string, now = false) {
  const decks = useStore.getState().ui?.engine.decks;
  const p = useMixPoint.getState().point;
  // a point placed on a playing song, still ahead: the mix starts there
  const at = !now && p && decks && pointOn(p.deck, decks[p.deck].track_id) && decks[p.deck].playing && ahead(p.bar, decks[p.deck].beat) ? p : undefined;
  api
    .quickTransition(kind ?? useQuickKind.getState().kind, at)
    .then((m) => {
      if (at) useMixPoint.setState({ point: null }); // the waveform shows the mix itself now
      toast(m, undefined, 6000);
    })
    .catch((e) => toast(String(e)));
}

const ahead = (bar: number, beat: number) => bar * 4 > beat + 0.1;

/** After placing a point on a waveform (or on a lyric): pick the transition that starts there. */
export function MixPointMenu() {
  const { point, menu } = useMixPoint();
  const { kind, set } = useQuickKind();
  const d = useStore((s) => (point ? s.ui?.engine.decks[point.deck] : undefined));
  if (!point || !menu || !d || d.track_id !== point.track) return null;
  const close = () => useMixPoint.setState({ menu: null });
  const passed = d.playing && !ahead(point.bar, d.beat);
  return (
    <Popover x={menu.x + 105} y={menu.y} width={210} onClose={close}>
      <div className="sm-title mix-point-title">
        <b>Mix out at bar {point.bar + 1}</b>
        {point.line && <small>“{point.line}”</small>}
      </div>
      {QUICK_KINDS.map(([k, l, help]) => (
        <button
          key={k}
          className={kind === k ? "on" : ""}
          disabled={passed}
          title={passed ? "The song is already past this point" : help}
          onClick={() => {
            set(k);
            close();
            if (d.playing) quickTransition(k);
            else toast(`${l} at bar ${point.bar + 1}: press ${l} once deck ${point.deck + 1} plays`);
          }}
        >
          <Icon name={kind === k ? "radioOn" : "radioOff"} size={12} />
          {l}
        </button>
      ))}
      <button onClick={() => useMixPoint.setState({ point: null, menu: null })}>
        <Icon name="trash" size={12} />
        Remove point
      </button>
    </Popover>
  );
}

function QuickTransition() {
  const decks = useStore((s) => s.ui?.engine.decks);
  const master = useStore((s) => s.ui?.engine.master ?? 0);
  const { kind, set } = useQuickKind();
  const placed = useMixPoint((s) => s.point);
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  if (!decks) return null;
  const playing = decks.map((d) => d.playing && !!d.track_id);
  const p = placed && playing[placed.deck] && pointOn(placed.deck, decks[placed.deck].track_id, placed) && ahead(placed.bar, decks[placed.deck].beat) ? placed : null;
  const from = p ? p.deck : playing[0] && playing[1] ? master : playing[0] ? 0 : playing[1] ? 1 : -1;
  const to = from < 0 ? -1 : 1 - from;
  const name = QUICK_KINDS.find((k) => k[0] === kind)?.[1] ?? "Blend";
  return (
    <div className={`quick-mix-wrap to-${to}`}>
      <button
        className={`quick-mix to-${to}`}
        data-ai="quickmix"
        disabled={from < 0}
        onClick={() => quickTransition()}
        title={from < 0 ? "Play a song to mix from" : `${name} into Deck ${to + 1} (T)`}
      >
        {to === 0 && <Icon name="left" size={13} className="qm-arrow" />}
        <span>{p ? `${name} at bar ${p.bar + 1}` : name}</span>
        {to === 1 && <Icon name="right" size={13} className="qm-arrow" />}
      </button>
      <button
        className={`quick-kind ${menu ? "on" : ""}`}
        onClick={(e) => {
          const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
          setMenu(menu ? null : { x: r.right, y: r.bottom });
        }}
        title="Kind of transition"
      >
        <Icon name="down" size={13} />
      </button>
      {menu && (
        <Popover x={menu.x} y={menu.y} width={210} onClose={() => setMenu(null)}>
          {QUICK_KINDS.map(([k, l, help]) => (
            <button
              key={k}
              className={kind === k ? "on" : ""}
              title={help}
              onClick={() => {
                set(k);
                setMenu(null);
                if (from >= 0) quickTransition(k);
              }}
            >
              <Icon name={kind === k ? "radioOn" : "radioOff"} size={12} />
              {l}
            </button>
          ))}
        </Popover>
      )}
    </div>
  );
}

export function Mixer() {
  const xf = useStore((s) => s.ui?.engine.crossfader ?? 0);
  const cueMix = useStore((s) => s.ui?.engine.cue_mix ?? 0.5);
  const hasCue = useStore((s) => !!s.ui?.engine.cue_out);
  const tr = useStore((s) => s.ui?.engine.transition);
  // the autopilot's own mixes aren't called off here, only one the DJ asked for
  const placedByDj = useStore((s) => !s.ui?.armed || s.ui.armed.notes === "quick transition");
  const ref = useRef<HTMLDivElement>(null);
  const liveX = useLive(xf);
  const nudgeX = (dv: number) => {
    const v = Math.max(-1, Math.min(1, liveX.get() + dv));
    api.setCrossfader(liveX.set(Math.abs(v) < 0.02 ? 0 : v));
  };
  const setX = (clientX: number) => {
    const r = ref.current!.getBoundingClientRect();
    const v = ((clientX - r.left) / r.width) * 2 - 1;
    api.setCrossfader(Math.abs(v) < 0.06 ? 0 : Math.max(-1, Math.min(1, v)));
  };
  return (
    <div className="mixer">
      <div className="channels">
        <Channel deck={0} />
        <Channel deck={1} />
      </div>
      {hasCue && (
        <div className="cue-mix">
          <span>Cue</span>
          <input type="range" min={0} max={1} step={0.01} value={cueMix} onChange={(e) => api.setCueMix(Number(e.target.value))} title="Headphone mix" />
          <span>Master</span>
        </div>
      )}
      {!tr && <MatchRow />}
      <div className="mix-status" data-ai="mixer">
        {tr ? (
          <>
            <div className="mix-style" title={tr.state === "armed" ? `Starts on bar ${Math.floor(tr.trigger_beat / 4) + 1}` : undefined}>
              {tr.style.replace("_", " ")}
            </div>
            {tr.state === "armed" && <MixCountdown bar={Math.floor(tr.trigger_beat / 4) + 1} />}
            {tr.state === "armed" && (
              <button className="mix-sooner" onClick={() => quickTransition(undefined, true)} title="Mix on the next phrase instead">
                Sooner
              </button>
            )}
            {tr.state === "armed" && placedByDj && (
              <button className="mix-sooner mix-cancel" onClick={() => api.cancelQuick().then((m) => toast(m)).catch((e) => toast(String(e)))} title="Call off this mix" aria-label="Call off this mix">
                <Icon name="x" size={11} />
              </button>
            )}
            {tr.state === "running" && (
              <div className="mix-bar">
                <div style={{ width: `${tr.progress * 100}%` }} />
              </div>
            )}
          </>
        ) : (
          <QuickTransition />
        )}
      </div>
      <div
        className="xfader"
        ref={ref}
        onPointerDown={(e) => {
          e.currentTarget.setPointerCapture(e.pointerId);
          setX(e.clientX);
        }}
        onPointerMove={(e) => e.currentTarget.hasPointerCapture(e.pointerId) && setX(e.clientX)}
        onDoubleClick={() => api.setCrossfader(0)}
        onMouseDown={(e) => e.preventDefault()}
        // only a sideways swipe: scrolling past it mustn't move the mix
        onWheel={(e) => Math.abs(e.deltaX) > Math.abs(e.deltaY) && nudgeX(e.deltaX / 400)}
        onKeyDown={(e) => {
          const step = e.shiftKey ? 0.02 : 0.1;
          if (e.key === "ArrowRight" || e.key === "ArrowUp") nudgeX(step);
          else if (e.key === "ArrowLeft" || e.key === "ArrowDown") nudgeX(-step);
          else return;
          e.preventDefault();
        }}
        role="slider"
        tabIndex={0}
        aria-label="Crossfader"
        aria-valuemin={-1}
        aria-valuemax={1}
        aria-valuenow={Math.round(xf * 100) / 100}
        title="Crossfader (double-click: centre)"
      >
        <div className="xfader-track" />
        <div className="xfader-cap" style={{ left: `calc(${(xf + 1) * 50}% - 9px)` }} />
      </div>
    </div>
  );
}
