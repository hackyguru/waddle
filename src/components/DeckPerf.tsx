import { useEffect, useRef, useState } from "react";
import { create } from "zustand";
import { api, toast, useStore, type FxKind, type PerfAction } from "../lib/api";
import { Icon } from "./ui";

/** The tempo slider's range (±%), shared by both decks; 100 = wide. */
const useRange = create<{ pct: number }>(() => ({ pct: 10 }));
/** Preferences changed the tempo fader's range: the faders follow without a restart. */
export const setTempoRange = (pct: number) => useRange.setState({ pct: pct || 10 });
let rangeLoaded = false;

const BEATS = [1 / 32, 1 / 16, 1 / 8, 1 / 4, 1 / 2, 1, 2, 4, 8, 16, 32];
const JUMPS = [1, 2, 4, 8, 16, 32, 64];
const RANGES = [6, 10, 16, 100];

export function fmtBeats(b: number): string {
  const f: Record<string, string> = { "0.75": "¾", "0.5": "½", "0.25": "¼", "0.125": "⅛", "0.0625": "1/16", "0.03125": "1/32" };
  return f[String(b)] ?? String(b);
}

const perf = (deck: number, a: PerfAction, v?: number) => api.deckPerf(deck, a, v).catch((er) => toast(String(er)));

/** Loop / beat jump / slip / reverse / censor / key lock: one row of deck buttons. */
export function PerfRow({ deck }: { deck: number }) {
  const d = useStore((s) => s.ui?.engine.decks[deck]);
  const [beats, setBeats] = useState(4);
  const [jump, setJump] = useState(16);
  const has = !!d?.track_id;
  const loopOn = !!d?.mloop_on;
  const loopLen = (() => {
    if (!d?.mloop || !d.bpm || !d.rate) return null;
    const bpm = d.bpm / d.rate; // the song's own tempo
    return ((d.mloop[1] - d.mloop[0]) * bpm) / 60;
  })();
  // the auto-loop size follows a loop that was halved / doubled
  useEffect(() => {
    if (loopOn && loopLen) {
      const near = BEATS.reduce((a, b) => (Math.abs(b - loopLen) < Math.abs(a - loopLen) ? b : a));
      if (Math.abs(near - loopLen) < 0.01) setBeats(near);
    }
  }, [loopOn, loopLen]);
  const step = (list: number[], v: number, dir: number) => list[Math.max(0, Math.min(list.length - 1, list.indexOf(v) + dir))] ?? v;

  return (
    <div className="perf-row">
      <div className="perf-group">
        <button className={`pbtn ${d?.loop_in != null && !loopOn ? "armed" : ""}`} disabled={!has} onClick={() => perf(deck, "loop_in")} data-ai={`loop-in:${deck}`} title="LOOP IN — mark where a loop starts (then OUT)">
          In
        </button>
        <button className="pbtn" disabled={!has || (d?.loop_in == null && !loopOn)} onClick={() => perf(deck, "loop_out")} data-ai={`loop-out:${deck}`} title="LOOP OUT — loop from the IN point to here (while looping: move the loop's end here)">
          Out
        </button>
        <button
          className={`pbtn ${loopOn ? "on" : ""}`}
          disabled={!d?.mloop}
          onClick={() => perf(deck, "reloop")}
          data-ai={`reloop:${deck}`}
          title={loopOn ? "EXIT — leave the loop, the song plays on" : "RELOOP — back into the last loop"}
        >
          {loopOn ? "Exit" : "Reloop"}
        </button>
      </div>
      <div className="perf-group">
        <button className="pbtn sm" disabled={!has} onClick={() => (loopOn ? perf(deck, "loop_halve") : setBeats(step(BEATS, beats, -1)))} data-ai={`loop-halve:${deck}`} title={loopOn ? "Halve the loop" : "Smaller loop size"}>
          ½×
        </button>
        <button
          className={`pbtn beats ${loopOn && loopLen != null && Math.abs(loopLen - beats) < 0.01 ? "on" : ""}`}
          disabled={!has}
          onClick={() => perf(deck, "auto_loop", beats)}
          data-ai={`autoloop:${deck}`}
          title={`Auto loop — loop ${fmtBeats(beats)} beat${beats === 1 ? "" : "s"} from here, in time (press again to leave)`}
        >
          Loop {fmtBeats(beats)}
        </button>
        <button className="pbtn sm" disabled={!has} onClick={() => (loopOn ? perf(deck, "loop_double") : setBeats(step(BEATS, beats, 1)))} data-ai={`loop-double:${deck}`} title={loopOn ? "Double the loop" : "Bigger loop size"}>
          2×
        </button>
      </div>
      <div className="perf-group">
        <button className="pbtn sm" disabled={!has} onClick={() => perf(deck, loopOn ? "loop_move" : "beat_jump", -jump)} data-ai={`jump-back:${deck}`} title={loopOn ? `Move the loop ${jump} beats back` : `Beat jump ${jump} beats back`}>
          <Icon name="chevronLeft" size={13} />
        </button>
        <button
          className="pbtn jump"
          disabled={!has}
          onClick={() => setJump(step(JUMPS, jump, 1) === jump ? JUMPS[0] : step(JUMPS, jump, 1))}
          onContextMenu={(e) => {
            e.preventDefault();
            setJump(step(JUMPS, jump, -1));
          }}
          title="Beat jump size — click for more, right-click for fewer"
        >
          {jump}
        </button>
        <button className="pbtn sm" disabled={!has} onClick={() => perf(deck, loopOn ? "loop_move" : "beat_jump", jump)} data-ai={`jump-fwd:${deck}`} title={loopOn ? `Move the loop ${jump} beats ahead` : `Beat jump ${jump} beats ahead`}>
          <Icon name="chevronRight" size={13} />
        </button>
      </div>
      <div className="perf-group">
        <button className={`pbtn ${d?.slip ? "on slip" : ""}`} onClick={() => perf(deck, "slip")} data-ai={`slip:${deck}`} title="SLIP — loops, reverse and censor play over the song; when they end it carries on where it would have been">
          Slip
        </button>
        <button className={`pbtn ${d?.reverse ? "on rev" : ""}`} disabled={!has} onClick={() => perf(deck, "reverse")} data-ai={`reverse:${deck}`} title="REVERSE — play backwards">
          Rev
        </button>
        <button
          className={`pbtn ${d?.censor ? "on rev" : ""}`}
          disabled={!has}
          onPointerDown={(e) => {
            e.currentTarget.setPointerCapture(e.pointerId);
            perf(deck, "censor", 1);
          }}
          onPointerUp={() => perf(deck, "censor", 0)}
          onPointerCancel={() => perf(deck, "censor", 0)}
          data-ai={`censor:${deck}`}
          title="CENSOR — hold: plays backwards, let go: back where the song would be"
        >
          Censor
        </button>
      </div>
    </div>
  );
}

/** On-screen tempo fader: drag (or wheel), double-click to reset; range and KEY LOCK beside it. */
export function TempoSlider({ deck }: { deck: number }) {
  const d = useStore((s) => s.ui?.engine.decks[deck]);
  const range = useRange((s) => s.pct);
  const ref = useRef<HTMLDivElement>(null);
  const drag = useRef<{ x: number; pct: number } | null>(null);
  const [live, setLive] = useState<number | null>(null);
  useEffect(() => {
    if (rangeLoaded) return;
    rangeLoaded = true;
    api.getSettings().then((s) => useRange.setState({ pct: s.mixing.tempo_slider_pct || 10 }));
  }, []);
  const pct = live ?? (d?.rate ? (d.rate - 1) * 100 : 0);
  const has = !!d?.track_id;
  const set = (p: number) => {
    const v = Math.max(-range, Math.min(range, Math.round(p * 100) / 100));
    setLive(v);
    api.setManualRate(deck, 1 + v / 100);
  };
  const frac = (pct + range) / (2 * range); // 0..1
  return (
    <div className="tempo-ctl">
      <button
        className={`pbtn ${d?.keylock ? "on key" : ""}`}
        onClick={() => perf(deck, "key_lock")}
        data-ai={`key-lock:${deck}`}
        title="KEY LOCK (master tempo) — change the tempo without changing the key"
      >
        Key
      </button>
      <div className="key-shift" title="KEY SHIFT — transpose the track, tempo unchanged (click the number to reset)">
        <button className="pbtn ks" disabled={!has} onClick={() => perf(deck, "key_down")} data-ai={`key-down:${deck}`}>♭</button>
        <button className={`pbtn ks-val ${d?.semis ? "on" : ""}`} disabled={!has} onClick={() => perf(deck, "key_reset")}>
          {d?.semis ? `${d.semis > 0 ? "+" : ""}${Math.round(d.semis)}` : "0"}
        </button>
        <button className="pbtn ks" disabled={!has} onClick={() => perf(deck, "key_up")} data-ai={`key-up:${deck}`}>♯</button>
      </div>
      <div
        ref={ref}
        className={`tempo-fader ${has ? "" : "off"}`}
        data-ai={`tempo:${deck}`}
        title={`Tempo ${pct >= 0 ? "+" : ""}${pct.toFixed(2)}% — drag; double-click to reset`}
        onPointerDown={(e) => {
          if (!has) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          drag.current = { x: e.clientX, pct };
        }}
        onPointerMove={(e) => {
          const g = drag.current;
          const r = ref.current?.getBoundingClientRect();
          if (!g || !r) return;
          const fine = e.shiftKey ? 0.1 : 1;
          set(g.pct + ((e.clientX - g.x) / r.width) * 2 * range * fine);
        }}
        onPointerUp={() => {
          drag.current = null;
          setTimeout(() => setLive(null), 300);
        }}
        onDoubleClick={() => {
          if (!has) return;
          setLive(null);
          perf(deck, "tempo", 0);
        }}
        onWheel={(e) => {
          if (!has) return;
          set(pct - Math.sign(e.deltaY) * (e.shiftKey ? 0.01 : 0.1));
          setTimeout(() => setLive(null), 300);
        }}
      >
        <div className="tf-mid" />
        <div className="tf-knob" style={{ left: `${Math.max(0, Math.min(1, frac)) * 100}%` }} />
      </div>
      <button
        className="pbtn range"
        onClick={() => {
          const next = RANGES[(RANGES.indexOf(range) + 1) % RANGES.length] ?? 10;
          useRange.setState({ pct: next });
          perf(deck, "tempo_range", next);
        }}
        title="Tempo range — ±6, ±10, ±16 % or WIDE"
      >
        {range >= 100 ? "Wide" : `±${range}`}
      </button>
    </div>
  );
}

const FX: { kind: FxKind; name: string; beats: number[]; tip: string }[] = [
  { kind: "echo", name: "Echo", beats: [1 / 16, 1 / 8, 1 / 4, 1 / 2, 3 / 4, 1, 2, 4], tip: "Repeats every n beats; rings on after you switch it off — an echo out" },
  { kind: "delay", name: "Delay", beats: [1 / 16, 1 / 8, 1 / 4, 1 / 2, 3 / 4, 1, 2, 4], tip: "A single repeat n beats later" },
  { kind: "ping_pong", name: "Ping Pong", beats: [1 / 16, 1 / 8, 1 / 4, 1 / 2, 3 / 4, 1, 2, 4], tip: "Repeats bouncing left ↔ right" },
  { kind: "spiral", name: "Spiral", beats: [1 / 16, 1 / 8, 1 / 4, 1 / 2, 3 / 4, 1, 2], tip: "Long, darkening repeats — for builds and big exits" },
  { kind: "reverb", name: "Reverb", beats: [1 / 4, 1 / 2, 1, 2, 4, 8, 16], tip: "Room size in beats: ¼ small room … 16 huge hall; the tail rings on" },
  { kind: "flanger", name: "Flanger", beats: [1, 2, 4, 8, 16, 32], tip: "A jet sweep over n beats" },
  { kind: "phaser", name: "Phaser", beats: [1, 2, 4, 8, 16, 32], tip: "A swirling sweep over n beats" },
  { kind: "trans", name: "Trans", beats: [1 / 16, 1 / 8, 1 / 4, 1 / 2, 1], tip: "Chops the sound on / off every n beats" },
  { kind: "roll", name: "Roll", beats: [1 / 16, 1 / 8, 1 / 4, 1 / 2, 1, 2, 4], tip: "Repeats the last n beats from the next beat — the song carries on underneath" },
];

/** Beat FX: effect · beats · level · ON. Starts on the next beat. */
export function FxUnit({ deck }: { deck: number }) {
  const fx = useStore((s) => s.ui?.engine.decks[deck].fx);
  const pending = useStore((s) => !!s.ui?.engine.decks[deck].fx_pending);
  const [lv, setLv] = useState<number | null>(null);
  if (!fx) return null;
  const def = FX.find((f) => f.kind === fx.kind) ?? FX[0];
  const on = fx.on;
  const set = (o: Parameters<typeof api.setFx>[1]) => api.setFx(deck, { on, ...o }).catch((e) => toast(String(e)));
  const bi = def.beats.findIndex((b) => Math.abs(b - fx.beats) < 1e-6);
  const stepBeats = (dir: number) => {
    const i = bi < 0 ? def.beats.findIndex((b) => b >= fx.beats) : bi + dir;
    const b = def.beats[Math.max(0, Math.min(def.beats.length - 1, i))];
    if (b != null) set({ beats: b });
  };
  const level = lv ?? fx.level;
  return (
    <div className="fx-unit" data-ai={`fx:${deck}`}>
      <span className="ctl-label">FX</span>
      <select value={fx.kind} title={def.tip} onChange={(e) => set({ kind: e.target.value as FxKind })}>
        {FX.map((f) => (
          <option key={f.kind} value={f.kind}>
            {f.name}
          </option>
        ))}
      </select>
      <div className="perf-group">
        <button className="pbtn sm" onClick={() => stepBeats(-1)} title="Fewer beats">
          <Icon name="chevronLeft" size={13} />
        </button>
        <span className="fx-beats" title="Length in beats">
          {fmtBeats(fx.beats)}
        </span>
        <button className="pbtn sm" onClick={() => stepBeats(1)} title="More beats">
          <Icon name="chevronRight" size={13} />
        </button>
      </div>
      <input
        className="fx-level"
        type="range"
        min={0}
        max={1}
        step={0.01}
        value={level}
        title={`Level / depth ${Math.round(level * 100)}%`}
        onChange={(e) => {
          const v = Number(e.target.value);
          setLv(v);
          set({ level: v });
        }}
        onPointerUp={() => setTimeout(() => setLv(null), 300)}
      />
      <button
        className={`pbtn fx-on ${on ? "on" : ""} ${pending ? "armed" : ""}`}
        onClick={() => set({ on: !on })}
        title={on ? "Switch the effect off (echo / reverb tails ring on)" : "Switch the effect on — it starts with the next beat"}
      >
        {on ? "On" : pending ? "…" : "Off"}
      </button>
    </div>
  );
}
