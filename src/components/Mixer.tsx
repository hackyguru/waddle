import { useRef } from "react";
import { api, Param, useStore } from "../lib/api";
import { THEME } from "../lib/theme";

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
      onDoubleClick={() => onChange(def)}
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

function Meter({ level }: { level: number }) {
  const segs = 14;
  const lit = Math.round(Math.min(1, level) * segs);
  return (
    <div className="meter">
      {Array.from({ length: segs }, (_, i) => {
        const idx = segs - 1 - i;
        const on = idx < lit;
        const color = idx >= segs - 2 ? "#f87171" : idx >= segs - 5 ? "#fbbf24" : "#34d399";
        return <div key={i} className="seg" style={{ background: on ? color : "#1f1f25" }} />;
      })}
    </div>
  );
}

function VFader({ value, onChange, ai }: { value: number; onChange: (v: number) => void; ai?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const set = (clientY: number) => {
    const r = ref.current!.getBoundingClientRect();
    onChange(Math.max(0, Math.min(1, 1 - (clientY - r.top) / r.height)));
  };
  return (
    <div
      className="vfader"
      data-ai={ai}
      ref={ref}
      onPointerDown={(e) => {
        e.currentTarget.setPointerCapture(e.pointerId);
        set(e.clientY);
      }}
      onPointerMove={(e) => e.currentTarget.hasPointerCapture(e.pointerId) && set(e.clientY)}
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
      <Knob ai={`ctl:${deck}:eq_high`} label="High" value={d.eq_high} max={2} bipolar def={1} onChange={set("eq_high")} color={color} />
      <Knob ai={`ctl:${deck}:eq_mid`} label="Mid" value={d.eq_mid} max={2} bipolar def={1} onChange={set("eq_mid")} color={color} />
      <Knob ai={`ctl:${deck}:eq_low`} label="Low" value={d.eq_low} max={2} bipolar def={1} onChange={set("eq_low")} color={color} />
      <Knob ai={`ctl:${deck}:filter`} label="Filter" value={d.filter} min={-1} max={1} bipolar onChange={set("filter")} color={THEME.accent} />
      <div className={`echo-led ${d.echo > 0.05 ? "on" : ""}`}>Echo</div>
      <button className={`pfl ${d.cue ? "on" : ""}`} onClick={() => api.togglePfl(deck)} title="Headphone cue">
        🎧
      </button>
      <div className="fader-row">
        <Meter level={d.level} />
        <VFader ai={`ctl:${deck}:volume`} value={d.volume} onChange={set("volume")} />
      </div>
    </div>
  );
}

export function Mixer() {
  const xf = useStore((s) => s.ui?.engine.crossfader ?? 0);
  const cueMix = useStore((s) => s.ui?.engine.cue_mix ?? 0.5);
  const hasCue = useStore((s) => !!s.ui?.engine.cue_out);
  const tr = useStore((s) => s.ui?.engine.transition);
  const ref = useRef<HTMLDivElement>(null);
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
      <div className="mix-status" data-ai="mixer">
        {tr ? (
          <>
            <div className="mix-style">{tr.style.replace("_", " ")}</div>
            <div className="mix-bar">
              <div style={{ width: `${tr.progress * 100}%` }} />
            </div>
          </>
        ) : (
          <div className="mix-style dim">No mix armed</div>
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
      >
        <div className="xfader-track" />
        <div className="xfader-cap" style={{ left: `calc(${(xf + 1) * 50}% - 9px)` }} />
      </div>
    </div>
  );
}
