import { useRef, useState } from "react";
import { api, getAnalysis, rememberAnalysis, toast, useStore, type GridOp } from "../lib/api";
import { Icon, Popover } from "./ui";

/** Beat-grid editor for the song on a deck: tempo, downbeat, nudge, tap. */
export function GridPanel({ deck, x, y, onClose }: { deck: number; x: number; y: number; onClose: () => void }) {
  const tid = useStore((s) => s.ui?.engine.decks[deck].track_id ?? null);
  const [, bump] = useState(0);
  const an = getAnalysis(tid);
  const [bpmText, setBpmText] = useState<string | null>(null);
  const taps = useRef<number[]>([]);
  const [tapBpm, setTapBpm] = useState<number | null>(null);

  const run = (op: GridOp, value?: number) =>
    api
      .gridEdit(deck, op, value)
      .then((a) => {
        if (tid != null) rememberAnalysis(tid, a);
        bump((n) => n + 1);
      })
      .catch((e) => toast(String(e)));

  const tap = () => {
    const now = performance.now();
    const t = taps.current.filter((x) => now - x < 2500); // a pause starts over
    t.push(now);
    taps.current = t.slice(-12);
    if (t.length >= 4) {
      const iv = (t[t.length - 1] - t[0]) / (t.length - 1);
      setTapBpm(Math.round((60000 / iv) * 100) / 100);
    } else setTapBpm(null);
  };

  if (!an) return null;
  return (
    <Popover x={x} y={y} width={330} onClose={onClose}>
      <div className="sm-title">
        <b>Beat grid</b> · {an.bpm.toFixed(2)} BPM · first downbeat {an.first_beat.toFixed(3)} s
        {an.grid_orig && <span className="dim"> · edited</span>}
      </div>
      <div className="grid-ed">
        <div className="grid-row">
          <span className="gl">Tempo</span>
          <input
            className="bpm-in"
            value={bpmText ?? an.bpm.toFixed(2)}
            onChange={(e) => setBpmText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                const v = Number(bpmText);
                if (v > 0) run("bpm", v);
                setBpmText(null);
              }
            }}
            onBlur={() => setBpmText(null)}
            title="Type the BPM and press Enter"
          />
          <button className="pbtn sm" onClick={() => run("bpm_nudge", -0.01)} title="−0.01 BPM">
            −
          </button>
          <button className="pbtn sm" onClick={() => run("bpm_nudge", 0.01)} title="+0.01 BPM">
            +
          </button>
          <button className="pbtn sm" onClick={() => run("half")} title="Half the tempo (e.g. 174 → 87)">
            ½
          </button>
          <button className="pbtn sm" onClick={() => run("double")} title="Double the tempo (e.g. 87 → 174)">
            ×2
          </button>
        </div>
        <div className="grid-row">
          <span className="gl">Tap</span>
          <button className="pbtn tap" onPointerDown={tap} title="Tap along to the beat (4+ taps)">
            TAP
          </button>
          <span className="tap-read">{tapBpm ? `${tapBpm.toFixed(2)} BPM` : "tap 4+ times…"}</span>
          <button className="pbtn" disabled={!tapBpm} onClick={() => tapBpm && run("bpm", tapBpm)} title="Use the tapped tempo">
            Use
          </button>
        </div>
        <div className="grid-row">
          <span className="gl">Move</span>
          <button className="pbtn sm" onClick={() => run("shift", -10)} title="Grid 10 ms earlier">
            <Icon name="chevronsLeft" size={13} />
          </button>
          <button className="pbtn sm" onClick={() => run("shift", -1)} title="Grid 1 ms earlier">
            <Icon name="chevronLeft" size={13} />
          </button>
          <button className="pbtn sm" onClick={() => run("shift", 1)} title="Grid 1 ms later">
            <Icon name="chevronRight" size={13} />
          </button>
          <button className="pbtn sm" onClick={() => run("shift", 10)} title="Grid 10 ms later">
            <Icon name="chevronsRight" size={13} />
          </button>
        </div>
        <div className="grid-row">
          <span className="gl">Here</span>
          <button className="pbtn" onClick={() => run("beat_here")} title="Move the nearest beat line to the playhead">
            Beat here
          </button>
          <button className="pbtn" onClick={() => run("downbeat_here")} title="The playhead is beat 1 of a bar">
            Downbeat here
          </button>
        </div>
        <div className="grid-row foot">
          {an.grid_orig && (
            <button className="pbtn" onClick={() => run("reset")} title={`Back to the analyzed grid (${an.grid_orig[0].toFixed(2)} BPM)`}>
              Reset
            </button>
          )}
        </div>
      </div>
    </Popover>
  );
}
