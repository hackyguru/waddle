import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, ControllerStatus, DeviceInfo, MidiAction, Settings, toast, useStore } from "../lib/api";

type Tab = "audio" | "controller" | "mixing" | "library" | "ai";

const BUFFER_SIZES = [64, 128, 256, 512, 1024, 2048];
const STYLES = ["bass_swap", "blend", "filter_sweep", "echo_out", "cut"];

const LEARNABLE: [MidiAction, string, boolean][] = [
  // action, label, per-deck
  ["play", "Play / Pause", true],
  ["cue", "Cue", true],
  ["sync", "Sync", true],
  ["pfl", "Headphone cue", true],
  ["volume", "Channel fader", true],
  ["eq_high", "EQ High", true],
  ["eq_mid", "EQ Mid", true],
  ["eq_low", "EQ Low", true],
  ["filter", "Filter", true],
  ["tempo", "Tempo slider", true],
  ["jog_touch", "Jog touch", true],
  ["jog_scratch", "Jog (scratch / bend)", true],
  ["load", "Load to deck", true],
  ["crossfader", "Crossfader", false],
  ["headphone_mix", "Headphone mix", false],
  ["browse_turn", "Browse encoder", false],
];

function pairLabel(p: [number, number] | null) {
  return p ? `${p[0] + 1}–${p[1] + 1}` : "Off";
}

function Row({ label, hint, children }: { label: string; hint?: string; children: React.ReactNode }) {
  return (
    <div className="pref-row">
      <div className="pref-label">
        {label}
        {hint && <div className="pref-hint">{hint}</div>}
      </div>
      <div className="pref-control">{children}</div>
    </div>
  );
}

function Toggle({ on, onChange }: { on: boolean; onChange: (v: boolean) => void }) {
  return (
    <button className={`toggle ${on ? "on" : ""}`} onClick={() => onChange(!on)}>
      <span />
    </button>
  );
}

export function Preferences() {
  const show = useStore((s) => s.showPrefs);
  const setShow = useStore((s) => s.setShowPrefs);
  const engine = useStore((s) => s.ui?.engine);
  const [tab, setTab] = useState<Tab>("audio");
  const [draft, setDraft] = useState<Settings | null>(null);
  const [devices, setDevices] = useState<DeviceInfo[]>([]);
  const [ctl, setCtl] = useState<ControllerStatus | null>(null);
  const [claude, setClaude] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!show) return;
    api.getSettings().then(setDraft);
    api.listAudioDevices().then(setDevices);
    api.connectionInfo().then((i) => setClaude(i.claude_path));
  }, [show]);

  // pick up bindings saved by MIDI Learn so Apply doesn't overwrite them
  useEffect(() => {
    const p = listen("midi://learned", () =>
      api.getSettings().then((s) => setDraft((d) => (d ? { ...d, controller: { ...d.controller, learned: s.controller.learned } } : d))),
    );
    return () => void p.then((u) => u());
  }, []);

  useEffect(() => {
    if (!show || tab !== "controller") return;
    const tick = () => api.controllerStatus().then(setCtl);
    tick();
    const i = setInterval(tick, 300);
    return () => clearInterval(i);
  }, [show, tab]);

  if (!show || !draft) return null;

  const set = (fn: (d: Settings) => void) => {
    const next: Settings = JSON.parse(JSON.stringify(draft));
    fn(next);
    setDraft(next);
  };

  const devName = draft.audio.device ?? devices.find((d) => d.is_default)?.name ?? "";
  const dev = devices.find((d) => d.name === devName);
  const channels = dev?.max_channels ?? engine?.channels ?? 2;
  const pairs: [number, number][] = [];
  for (let c = 0; c + 1 < channels; c += 2) pairs.push([c, c + 1]);
  const ddj = devices.find((d) => /ddj|pioneer/i.test(d.name) && d.max_channels >= 4);

  const apply = async (close: boolean) => {
    setBusy(true);
    try {
      const info = await api.saveSettings(draft);
      if (info) toast(`Audio: ${info.device} · ${info.sample_rate} Hz${info.latency_ms ? ` · ${info.latency_ms.toFixed(1)} ms` : ""}`);
      else toast("Preferences saved");
      if (close) setShow(false);
    } catch (e) {
      toast(`Couldn't apply: ${e}`);
    } finally {
      setBusy(false);
    }
  };

  const latency = draft.audio.buffer_size ? (draft.audio.buffer_size / (draft.audio.sample_rate ?? engine?.sample_rate ?? 48000)) * 1000 : null;

  return (
    <div className="modal-bg" onClick={() => setShow(false)}>
      <div className="modal prefs" onClick={(e) => e.stopPropagation()}>
        <div className="prefs-side">
          <div className="modal-title">Preferences</div>
          {(
            [
              ["audio", "Audio"],
              ["controller", "Controller"],
              ["mixing", "Mixing"],
              ["library", "Library"],
              ["ai", "AI DJ"],
            ] as [Tab, string][]
          ).map(([t, l]) => (
            <div key={t} className={`side-item ${tab === t ? "on" : ""}`} onClick={() => setTab(t)}>
              {l}
            </div>
          ))}
        </div>
        <div className="prefs-main">
          {tab === "audio" && (
            <>
              <h3>Audio output</h3>
              {engine?.audio_error && <div className="pref-error">Last error: {engine.audio_error}</div>}
              {ddj && (draft.audio.device !== ddj.name || !draft.audio.cue_out) && (
                <div className="pref-callout">
                  <b>{ddj.name}</b> detected.
                  <button
                    className="btn small primary"
                    onClick={() =>
                      set((d) => {
                        d.audio.device = ddj.name;
                        d.audio.master_out = [0, 1];
                        d.audio.cue_out = [2, 3];
                      })
                    }
                  >
                    Use controller sound card (Master 1–2, Headphones 3–4)
                  </button>
                </div>
              )}
              <Row label="Output device">
                <select
                  value={draft.audio.device ?? ""}
                  onChange={(e) =>
                    set((d) => {
                      d.audio.device = e.target.value || null;
                      d.audio.sample_rate = null;
                      d.audio.buffer_size = null;
                      d.audio.master_out = null;
                      d.audio.cue_out = null;
                    })
                  }
                >
                  <option value="">System default{devices.find((d) => d.is_default) ? ` (${devices.find((d) => d.is_default)!.name})` : ""}</option>
                  {devices.map((d) => (
                    <option key={d.name} value={d.name}>
                      {d.name} — {d.max_channels} ch
                    </option>
                  ))}
                </select>
              </Row>
              <Row label="Sample rate">
                <select value={draft.audio.sample_rate ?? ""} onChange={(e) => set((d) => void (d.audio.sample_rate = e.target.value ? Number(e.target.value) : null))}>
                  <option value="">Device default</option>
                  {(dev?.sample_rates ?? [44100, 48000]).map((r) => (
                    <option key={r} value={r}>
                      {(r / 1000).toFixed(1)} kHz
                    </option>
                  ))}
                </select>
              </Row>
              <Row label="Buffer size" hint="Smaller = lower latency, more CPU. Raise it if you hear clicks.">
                <select value={draft.audio.buffer_size ?? ""} onChange={(e) => set((d) => void (d.audio.buffer_size = e.target.value ? Number(e.target.value) : null))}>
                  <option value="">Device default</option>
                  {BUFFER_SIZES.filter((b) => (dev?.buffer_min ?? 0) <= b && b <= (dev?.buffer_max ?? 1e9)).map((b) => (
                    <option key={b} value={b}>
                      {b} samples
                    </option>
                  ))}
                </select>
                {latency != null && <span className="pref-hint inline">≈ {latency.toFixed(1)} ms</span>}
              </Row>
              <h3>Output routing</h3>
              <Row label="Master out" hint="Speakers / PA">
                <select
                  value={pairLabel(draft.audio.master_out ?? [0, 1])}
                  onChange={(e) => set((d) => void (d.audio.master_out = pairs.find((p) => pairLabel(p) === e.target.value) ?? [0, 1]))}
                >
                  {pairs.map((p) => (
                    <option key={pairLabel(p)}>{pairLabel(p)}</option>
                  ))}
                </select>
              </Row>
              <Row label="Headphones out" hint={channels < 4 ? "Needs a 4-channel interface (e.g. your controller's sound card)" : "Pre-listen (cue) the next track"}>
                <select
                  value={pairLabel(draft.audio.cue_out)}
                  disabled={channels < 4}
                  onChange={(e) => set((d) => void (d.audio.cue_out = pairs.find((p) => pairLabel(p) === e.target.value) ?? null))}
                >
                  <option>Off</option>
                  {pairs
                    .filter((p) => pairLabel(p) !== pairLabel(draft.audio.master_out ?? [0, 1]))
                    .map((p) => (
                      <option key={pairLabel(p)}>{pairLabel(p)}</option>
                    ))}
                </select>
              </Row>
              <Row label="Master limiter" hint="Soft-clips peaks so the master never distorts">
                <Toggle on={draft.mixing.limiter} onChange={(v) => set((d) => void (d.mixing.limiter = v))} />
              </Row>
              <div className="pref-status">
                Now: {engine?.output} · {engine?.sample_rate} Hz · {engine?.channels} ch · master {pairLabel(engine?.master_out ?? [0, 1])} · headphones{" "}
                {pairLabel(engine?.cue_out ?? null)}
              </div>
            </>
          )}

          {tab === "controller" && (
            <>
              <h3>MIDI controller</h3>
              <Row label="Enable controllers">
                <Toggle on={draft.controller.enabled} onChange={(v) => set((d) => void (d.controller.enabled = v))} />
              </Row>
              <Row label="Device" hint="Auto-detect connects the first Pioneer DDJ found">
                <select value={draft.controller.port ?? ""} onChange={(e) => set((d) => void (d.controller.port = e.target.value || null))}>
                  <option value="">Auto-detect</option>
                  {(ctl?.inputs ?? []).map((n) => (
                    <option key={n}>{n}</option>
                  ))}
                </select>
                <button className="btn small" onClick={() => api.controllerReconnect()}>
                  Reconnect
                </button>
              </Row>
              <Row label="Use controller's sound card" hint="On connect, play the master through it (1–2) and route headphones to 3–4. Unplugging switches back.">
                <Toggle on={draft.controller.auto_audio} onChange={(v) => set((d) => void (d.controller.auto_audio = v))} />
              </Row>
              <Row label="Mapping preset">
                <select value={draft.controller.preset} onChange={(e) => set((d) => void (d.controller.preset = e.target.value))}>
                  <option value="ddj-flx4">Pioneer DDJ-FLX4 / DDJ-400</option>
                  <option value="none">None (MIDI Learn only)</option>
                </select>
              </Row>
              <Row label="Jog sensitivity">
                <input
                  type="range"
                  min={0.2}
                  max={3}
                  step={0.1}
                  value={draft.controller.jog_sensitivity}
                  onChange={(e) => set((d) => void (d.controller.jog_sensitivity = Number(e.target.value)))}
                />
                <span className="pref-hint inline">{draft.controller.jog_sensitivity.toFixed(1)}×</span>
              </Row>
              <div className="pref-status">
                {ctl?.connected ? (
                  <span className="ok">● Connected: {ctl.connected}</span>
                ) : (
                  <span className="dim">○ No controller connected{ctl?.inputs.length ? ` (${ctl.inputs.length} MIDI input${ctl.inputs.length > 1 ? "s" : ""} found)` : " — plug one in via USB"}</span>
                )}
                {ctl?.error && <div className="pref-error">{ctl.error}</div>}
              </div>
              <div className="midi-monitor">
                <div className="pref-hint">MIDI monitor</div>
                <div className="mono">{ctl?.monitor.length ? ctl.monitor.slice(-6).join("   ") : "move a control…"}</div>
              </div>

              <h3>MIDI Learn {ctl?.learning && <span className="learning">— move or press a control now… <button className="btn small" onClick={() => api.midiCancelLearn()}>Cancel</button></span>}</h3>
              <div className="pref-hint">Custom mappings override the preset. Save first if you changed the device above.</div>
              <div className="learn-grid">
                {LEARNABLE.map(([action, label, perDeck]) => (
                  <div key={action} className="learn-row">
                    <span>{label}</span>
                    {(perDeck ? [0, 1] : [0]).map((deck) => {
                      const bound = draft.controller.learned.find((b) => b.action === action && b.deck === deck);
                      const active = ctl?.learning?.action === action && ctl.learning.deck === deck;
                      return (
                        <button
                          key={deck}
                          className={`btn small ${active ? "primary" : ""}`}
                          onClick={() => api.midiLearn(action, deck)}
                        >
                          {perDeck ? `Deck ${deck + 1}` : "Learn"}
                          {bound ? ` · ${bound.status.toString(16).toUpperCase()} ${bound.data1.toString(16).toUpperCase().padStart(2, "0")}` : ""}
                        </button>
                      );
                    })}
                  </div>
                ))}
              </div>
              {draft.controller.learned.length > 0 && (
                <button
                  className="btn small danger"
                  onClick={() => api.midiClearLearned(null).then(() => set((d) => void (d.controller.learned = [])))}
                >
                  Clear {draft.controller.learned.length} custom mapping{draft.controller.learned.length > 1 ? "s" : ""}
                </button>
              )}
            </>
          )}

          {tab === "mixing" && (
            <>
              <h3>Mixing</h3>
              <Row label="Sync range" hint="Max tempo change to beat-match a track; beyond it the AI uses an echo-out">
                <select value={draft.mixing.sync_range_pct} onChange={(e) => set((d) => void (d.mixing.sync_range_pct = Number(e.target.value)))}>
                  {[4, 6, 8, 10, 16].map((r) => (
                    <option key={r} value={r}>
                      ±{r}%
                    </option>
                  ))}
                </select>
              </Row>
              <Row label="Tempo slider range" hint="On-screen and hardware tempo fader">
                <select value={draft.mixing.tempo_slider_pct} onChange={(e) => set((d) => void (d.mixing.tempo_slider_pct = Number(e.target.value)))}>
                  {[6, 8, 10, 16, 100].map((r) => (
                    <option key={r} value={r}>
                      {r >= 100 ? "Wide (±100%)" : `±${r}%`}
                    </option>
                  ))}
                </select>
              </Row>
              <Row label="Default transition" hint="Used when the AI hasn't planned a pair">
                <select value={draft.mixing.default_style} onChange={(e) => set((d) => void (d.mixing.default_style = e.target.value))}>
                  {STYLES.map((s) => (
                    <option key={s} value={s}>
                      {s.replace("_", " ")}
                    </option>
                  ))}
                </select>
              </Row>
              <Row label="Quantize" hint="Snap cue and hot cue points to the beat grid">
                <Toggle on={draft.mixing.quantize} onChange={(v) => set((d) => void (d.mixing.quantize = v))} />
              </Row>
              <Row
                label="Prepare vocals / music"
                hint="Separate each song loaded on a deck in the background (about a minute, low priority) so the VOCALS / MUSIC buttons work instantly. Off: it happens when you first press one."
              >
                <Toggle on={draft.mixing.auto_stems} onChange={(v) => set((d) => void (d.mixing.auto_stems = v))} />
              </Row>
              <Row
                label="Prepare the whole library"
                hint="Also prepare every other song in the background, newest imports first (vocals / music, then lyrics), so the AI DJ knows each song's verses, choruses and hooks. One song at a time, low priority. Off: only songs on the decks and in the set."
              >
                <Toggle on={draft.mixing.prepare_library} onChange={(v) => set((d) => void (d.mixing.prepare_library = v))} />
              </Row>
            </>
          )}

          {tab === "library" && (
            <>
              <h3>Analysis</h3>
              <Row label="BPM range" hint="Detection picks tempos inside this range (fixes half/double errors). DnB-only crates: 140–190.">
                <input type="number" value={draft.library.bpm_min} onChange={(e) => set((d) => void (d.library.bpm_min = Number(e.target.value)))} />
                <span className="dim">to</span>
                <input type="number" value={draft.library.bpm_max} onChange={(e) => set((d) => void (d.library.bpm_max = Number(e.target.value)))} />
              </Row>
              <Row label="Re-analyze" hint="Runs analysis again for every track with the current settings">
                <button
                  className="btn small"
                  onClick={async () => {
                    await api.saveSettings(draft);
                    const n = await api.reanalyzeAll();
                    toast(`Re-analyzing ${n} tracks`);
                  }}
                >
                  Re-analyze library
                </button>
              </Row>
            </>
          )}

          {tab === "ai" && (
            <>
              <h3>AI DJ</h3>
              <Row label="Claude Code">{claude ? <span className="ok">● {claude}</span> : <span className="pref-error">Not found</span>}</Row>
              <Row label="Keep the set going" hint="Ask the AI for more tracks when the queue runs low">
                <Toggle on={draft.ai.auto_extend} onChange={(v) => set((d) => void (d.ai.auto_extend = v))} />
              </Row>
              <Row label="AI cursor" hint="Act out every AI action on screen — searching, dragging tracks onto decks, pressing play, riding the knobs">
                <Toggle on={draft.ai.cursor} onChange={(v) => set((d) => void (d.ai.cursor = v))} />
              </Row>
              <Row label="Model" hint="Passed to Claude Code as --model (e.g. sonnet, opus). Empty = your default.">
                <input type="text" placeholder="default" value={draft.ai.model ?? ""} onChange={(e) => set((d) => void (d.ai.model = e.target.value || null))} />
              </Row>
            </>
          )}

          <div className="prefs-footer">
            <button className="btn" onClick={() => setShow(false)}>
              Cancel
            </button>
            <button className="btn" disabled={busy} onClick={() => apply(false)}>
              Apply
            </button>
            <button className="btn primary" disabled={busy} onClick={() => apply(true)}>
              OK
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
