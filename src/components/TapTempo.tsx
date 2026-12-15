import { useEffect, useRef, useState } from "react";
import { api, toast, type Track } from "../lib/api";
import { Icon, Popover } from "./ui";

/** Set a song's tempo by hand: tap along (the button, Space or T) or type it. */
export function TapTempo({ t, x, y, onClose }: { t: Track; x: number; y: number; onClose: () => void }) {
  const [bpm, setBpm] = useState(t.bpm ? t.bpm.toFixed(1) : "");
  const [taps, setTaps] = useState(0);
  const times = useRef<number[]>([]);
  const tap = () => {
    const now = performance.now();
    // a pause of 2 s starts over
    const last = times.current[times.current.length - 1];
    if (last != null && now - last < 150) return; // a bounce, not a beat
    if (last != null && now - last > 2000) times.current = [];
    times.current = [...times.current, now].slice(-9);
    const ts = times.current;
    setTaps(ts.length);
    if (ts.length >= 2) setBpm(((60000 * (ts.length - 1)) / (ts[ts.length - 1] - ts[0])).toFixed(1));
  };
  const tapRef = useRef(tap);
  tapRef.current = tap;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.target as HTMLElement | null)?.tagName === "INPUT") return;
      if (e.key !== " " && e.key.toLowerCase() !== "t") return;
      e.preventDefault();
      e.stopPropagation();
      if (!e.repeat) tapRef.current();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
  const n = Number(bpm);
  const ok = n >= 40 && n <= 250;
  const save = () => {
    if (!ok) return;
    api
      .setTrackBpm(t.id, Math.round(n * 10) / 10)
      .then(() => toast(`${t.title} · ${n.toFixed(1)} BPM`))
      .catch((e) => toast(String(e)));
    onClose();
  };
  return (
    <Popover x={x} y={y} width={240} onClose={onClose}>
      <div className="tap-tempo">
        <div className="tap-title">Tempo · {t.title}</div>
        <button className={`tap-pad ${taps ? "on" : ""}`} onPointerDown={tap} key={taps} title="Tap along with the beat (Space or T)">
          <Icon name="gauge" size={14} />
          {taps < 2 ? "Tap along" : `${taps} taps`}
        </button>
        <div className="tap-row">
          <input
            type="number"
            min={40}
            max={250}
            step={0.1}
            value={bpm}
            onChange={(e) => setBpm(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && save()}
          />
          <span className="dim2">BPM</span>
          <button className="chip" disabled={!(n / 2 >= 40)} onClick={() => setBpm((n / 2).toFixed(1))} title="Half">
            ½×
          </button>
          <button className="chip" disabled={!(n > 0 && n * 2 <= 250)} onClick={() => setBpm((n * 2).toFixed(1))} title="Double">
            2×
          </button>
          <button className="chip on" disabled={!ok} onClick={save}>
            Save
          </button>
        </div>
      </div>
    </Popover>
  );
}
