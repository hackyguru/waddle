import { useEffect, useState } from "react";
import { create } from "zustand";
import { open } from "@tauri-apps/plugin-dialog";
import { api, IMPORT_EXTENSIONS, toast, useStore, type SamplerSlot } from "../lib/api";
import { Popover } from "./ui";

const BUILTINS = [
  "Air horn", "Siren", "Riser", "Impact", "Kick", "Clap", "Snare roll", "Laser",
  "Downlifter", "Rewind", "Hi-hat", "Sub drop", "Vox hey", "Noise sweep", "Gunshot", "Scratch",
];

export const useSamplerOpen = create<{ open: boolean }>(() => ({ open: false }));

/** 16 pads over the mix: click plays (on the next beat), right-click sets the pad up. */
export function SamplerPanel() {
  const isOpen = useSamplerOpen((s) => s.open);
  const states = useStore((s) => s.ui?.engine.sampler);
  const vol = useStore((s) => s.ui?.engine.sampler_vol ?? 0.8);
  const decks = useStore((s) => s.ui?.engine.decks.map((d) => d.track_id != null).join(","));
  const [bank, setBank] = useState<(SamplerSlot | null)[]>([]);
  const [menu, setMenu] = useState<{ i: number; x: number; y: number } | null>(null);
  const reload = () => api.samplerBank().then(setBank).catch(() => {});
  useEffect(() => {
    if (isOpen) reload();
  }, [isOpen]);
  if (!isOpen) return null;
  const run = (p: Promise<unknown>) =>
    p
      .then((m) => {
        if (typeof m === "string") toast(m);
        reload();
      })
      .catch((e) => toast(String(e)));
  const slot = menu ? bank[menu.i] : null;
  const hasDeck = (decks ?? "").split(",").map((x) => x === "true");
  return (
    <div className="sampler">
      <div className="sampler-head">
        <b>Sampler</b>
        <span className="dim">click a pad to play it on the next beat · right-click to change it · pads 1–8 / 9–16 are the left / right deck's pads in SAMPLER mode</span>
        <label className="sampler-vol" title="Sampler volume">
          VOL
          <input type="range" min={0} max={1.2} step={0.01} value={vol} onChange={(e) => api.samplerVolume(Number(e.target.value))} />
        </label>
        <button className="pbtn sm" onClick={() => useSamplerOpen.setState({ open: false })} title="Close">
          ✕
        </button>
      </div>
      <div className="sampler-pads">
        {Array.from({ length: 16 }, (_, i) => {
          const s = bank[i];
          const st = states?.[i] ?? 0;
          return (
            <button
              key={i}
              data-ai={`sampler:${i}`}
              className={`spad ${s ? "set" : ""} ${st === 2 ? "playing" : ""} ${st === 3 ? "waiting" : ""} ${s?.looped ? "loop" : ""}`}
              onClick={(e) => (s ? api.samplerPlay(i, e.shiftKey) : setMenu({ i, x: e.clientX, y: e.clientY }))}
              onContextMenu={(e) => {
                e.preventDefault();
                setMenu({ i, x: e.clientX, y: e.clientY });
              }}
              title={s ? `${s.name}${s.looped ? " (loop — click again to stop)" : ""} · ⇧-click stops · right-click to change` : "Empty — click to choose a sound"}
            >
              <span className="snum">{i + 1}</span>
              <span className="sname">{s?.name ?? "—"}</span>
              {s?.looped && <span className="sloop">⟳</span>}
            </button>
          );
        })}
      </div>
      {menu && (
        <Popover x={menu.x} y={menu.y} width={300} onClose={() => setMenu(null)}>
          <div className="sm-title">
            <b>Pad {menu.i + 1}</b> {slot && `· ${slot.name}`}
          </div>
          {slot && (
            <div className="spad-opts">
              <label>
                <input type="checkbox" checked={slot.looped} onChange={(e) => run(api.samplerEdit(menu.i, { looped: e.target.checked }))} /> Loop
              </label>
              <label title="Start on the next beat (loops: the next bar, in the mix's tempo)">
                <input type="checkbox" checked={slot.sync} onChange={(e) => run(api.samplerEdit(menu.i, { sync: e.target.checked }))} /> On the beat
              </label>
              <label className="sgain">
                Level
                <input type="range" min={0} max={1.5} step={0.01} defaultValue={slot.gain} onChange={(e) => api.samplerEdit(menu.i, { gain: Number(e.target.value) })} />
              </label>
            </div>
          )}
          <div className="sm-sep" />
          <div className="sm-sub">Grab a loop from a deck (from the beat it's on)</div>
          <div className="grab-row">
            {[0, 1].map((d) => (
              <div key={d} className="grab-deck">
                <span>Deck {d + 1}</span>
                {[1, 2, 4, 8].map((b) => (
                  <button
                    key={b}
                    className="pbtn sm"
                    disabled={!hasDeck[d]}
                    onClick={() => {
                      setMenu(null);
                      run(api.samplerGrab(menu.i, d, b));
                    }}
                  >
                    {b}
                  </button>
                ))}
              </div>
            ))}
          </div>
          <div className="sm-sep" />
          <div className="sm-sub">Built-in sounds</div>
          <div className="builtin-grid">
            {BUILTINS.map((n) => (
              <button
                key={n}
                onClick={() => {
                  setMenu(null);
                  run(api.samplerAssign(menu.i, { builtin: n }));
                }}
              >
                {n}
              </button>
            ))}
          </div>
          <div className="sm-sep" />
          <button
            onClick={async () => {
              const i = menu.i;
              setMenu(null);
              const f = await open({ multiple: false, title: "Choose a sample", filters: [{ name: "Audio", extensions: IMPORT_EXTENSIONS }] });
              if (typeof f === "string") run(api.samplerAssign(i, { file: f }));
            }}
          >
            📂 Load an audio file…<small>Up to 30 seconds</small>
          </button>
          {slot && (
            <button
              className="danger"
              onClick={() => {
                const i = menu.i;
                setMenu(null);
                run(api.samplerAssign(i, { clear: true }));
              }}
            >
              ✕ Empty this pad
            </button>
          )}
        </Popover>
      )}
    </div>
  );
}
