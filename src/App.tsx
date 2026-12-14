import { useEffect, useState, type PointerEvent as RPointerEvent } from "react";
import { SamplerPanel, useSamplerOpen } from "./components/Sampler";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { api, toast, importMusic, useStore } from "./lib/api";
import { ScrollingWave } from "./components/Waveforms";
import { Deck } from "./components/Deck";
import { Mixer } from "./components/Mixer";
import { Browser, Sidebar } from "./components/Browser";
import { AudiusBrowser } from "./components/AudiusBrowser";
import { AIPanel } from "./components/AIPanel";
import { Preferences } from "./components/Preferences";
import { SegmentPicker } from "./components/SegmentPicker";
import { useDrag } from "./lib/drag";
import { useLayout } from "./lib/layout";
import { AICursor } from "./components/AICursor";

function MainBrowser() {
  const view = useStore((s) => s.view);
  return view === "audius" ? <AudiusBrowser /> : <Browser />;
}

function DragGhost() {
  const p = useDrag((s) => s.p);
  const x = useDrag((s) => s.x);
  const y = useDrag((s) => s.y);
  const over = useDrag((s) => s.over);
  if (!p) return null;
  const [kind, d] = over?.split(":") ?? [];
  const hint = kind === "deck" || kind === "queue" ? `→ Deck ${Number(d) + 1}` : "drop on a deck";
  return (
    <div className="drag-ghost" style={{ left: x + 14, top: y + 10 }}>
      ♪ {p.label} <span className={over ? "ok" : "dim"}>{hint}</span>
    </div>
  );
}

function Clock() {
  const [t, setT] = useState(new Date());
  useEffect(() => {
    const i = setInterval(() => setT(new Date()), 1000);
    return () => clearInterval(i);
  }, []);
  return <span className="clock">{t.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}</span>;
}

function ControllerChip() {
  const [name, setName] = useState<string | null>(null);
  useEffect(() => {
    const tick = () => api.controllerStatus().then((s) => setName(s.connected));
    tick();
    const i = setInterval(tick, 2000);
    return () => clearInterval(i);
  }, []);
  if (!name) return null;
  return <span className="ctl-chip" title="MIDI controller connected">🎛 {name}</span>;
}

function RecButton() {
  const rec = useStore((s) => s.ui?.recording ?? null);
  const secs = rec ? Math.floor(rec[1]) : 0;
  const t = `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`;
  return (
    <button
      className={`rec-btn ${rec ? "on" : ""}`}
      data-ai="rec"
      title={rec ? `Recording to ${rec[0]} — click to stop and save` : "Record the mix (what's playing on the master) to a WAV file in Music › Waddle › Recordings"}
      onClick={() =>
        rec
          ? api
              .record(false)
              .then((p) => toast(`Mix saved (${t})`, { label: "Show in Finder", run: () => api.revealFile(p) }, 8000))
              .catch((e) => toast(String(e)))
          : api.record(true).catch((e) => toast(String(e)))
      }
    >
      <span className="dot" />
      {rec ? t : "Rec"}
    </button>
  );
}

function TopBar() {
  const ui = useStore((s) => s.ui);
  const samplerOpen = useSamplerOpen((s) => s.open);
  const master = ui ? ui.engine.decks[ui.engine.master] : null;
  const tr = ui?.engine.transition;
  return (
    <div className="topbar">
      <div className="brand">
        <img src="/penguin.svg" alt="" />
        <span>Waddle</span>
      </div>
      <div className="top-center">
        <div className="master-bpm">
          <span className="lbl">Master</span>
          <span className="val">{master && master.bpm > 0 ? master.bpm.toFixed(2) : "---.--"}</span>
          <span className="lbl">BPM</span>
        </div>
        {ui?.autopilot && <div className="pill auto">Autopilot</div>}
        {tr?.state === "running" && <div className="pill mixing">Mixing · {tr.style.replace("_", " ")}</div>}
      </div>
      <button
        className={`top-sampler ${samplerOpen ? "on" : ""}`}
        data-ai="sampler-open"
        onClick={() => useSamplerOpen.setState({ open: !samplerOpen })}
        title="Sampler — 16 pads of one-shots and loops, on the beat"
      >
        ▦ Sampler
      </button>
      <RecButton />
      <WavesToggle />
      <div className="top-right">
        <ControllerChip />
        <span className="out" title="Audio output">
          🔈 {ui?.engine.output || "…"}
          {ui?.engine.cue_out && " · 🎧"}
        </span>
        <Clock />
        <button className="icon-btn" title="Preferences (⌘,)" onClick={() => useStore.getState().setShowPrefs(true)}>
          ⚙
        </button>
      </div>
    </div>
  );
}

function WavesToggle() {
  const on = useLayout((s) => s.waves);
  return (
    <button
      className={`top-waves ${on ? "on" : ""}`}
      onClick={() => useLayout.setState({ waves: !on })}
      title={on ? "Hide the big waveforms — more room for the decks and library" : "Show the big scrolling waveforms"}
    >
      <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round">
        <path d="M1 7h1M4 4v6M7 2v10M10 5v4M13 7h0" />
      </svg>
      Waves
    </button>
  );
}

/** Drag to give the library more or less height; double-click for automatic. */
function Splitter() {
  const drag = (e: RPointerEvent<HTMLDivElement>) => {
    const lower = document.querySelector<HTMLElement>(".app > .lower");
    if (!lower) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    const y0 = e.clientY;
    const h0 = lower.getBoundingClientRect().height;
    const el = e.currentTarget;
    const move = (ev: PointerEvent) => {
      const max = window.innerHeight - 160;
      useLayout.setState({ lowerH: Math.round(Math.max(190, Math.min(max, h0 + (y0 - ev.clientY)))) });
    };
    const up = () => {
      el.removeEventListener("pointermove", move);
      el.removeEventListener("pointerup", up);
      el.classList.remove("dragging");
    };
    el.classList.add("dragging");
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up);
  };
  return (
    <div
      className="splitter"
      onPointerDown={drag}
      onDoubleClick={() => useLayout.setState({ lowerH: null })}
      title="Drag to resize the library · double-click to reset"
    />
  );
}

function ConnectModal() {
  const show = useStore((s) => s.showConnect);
  const setShow = useStore((s) => s.setShowConnect);
  const [info, setInfo] = useState<{ mcp_url: string; claude_path: string | null; command: string } | null>(null);
  const [copied, setCopied] = useState("");
  useEffect(() => {
    if (show) api.connectionInfo().then(setInfo);
  }, [show]);
  if (!show) return null;
  const copy = (s: string, k: string) => {
    navigator.clipboard.writeText(s);
    setCopied(k);
    setTimeout(() => setCopied(""), 1500);
  };
  const json = info ? JSON.stringify({ mcpServers: { waddle: { type: "http", url: info.mcp_url } } }, null, 2) : "";
  return (
    <div className="modal-bg" onClick={() => setShow(false)}>
      <div className="modal" onClick={(e) => e.stopPropagation()}>
        <div className="modal-title">Connect your AI</div>
        <div className="step">
          <div className="step-h">
            <b>1. Claude Code (built-in)</b>
            <span className={`status ${info?.claude_path ? "ok" : "bad"}`}>{info?.claude_path ? "found" : "not found"}</span>
          </div>
          <div className="dim small">
            {info?.claude_path
              ? `Using ${info.claude_path}. The “Mix it” box runs it headless with your own login — no API key needed.`
              : "Install Claude Code, sign in once in a terminal, then re-detect."}
          </div>
          <button className="btn small" onClick={() => api.redetectClaude().then(() => api.connectionInfo().then(setInfo))}>
            Re-detect
          </button>
        </div>
        <div className="step">
          <div className="step-h">
            <b>2. Drive it from your own Claude Code session</b>
          </div>
          <div className="code" onClick={() => info && copy(info.command, "cmd")}>
            {info?.command}
            <span className="copy">{copied === "cmd" ? "copied" : "copy"}</span>
          </div>
        </div>
        <div className="step">
          <div className="step-h">
            <b>3. Any other MCP client</b>
          </div>
          <pre className="code" onClick={() => copy(json, "json")}>
            {json}
            <span className="copy">{copied === "json" ? "copied" : "copy"}</span>
          </pre>
        </div>
        <div className="modal-actions">
          <button className="btn primary" onClick={() => setShow(false)}>
            Done
          </button>
        </div>
      </div>
    </div>
  );
}

function DropZone() {
  const [over, setOver] = useState(false);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    getCurrentWebview()
      .onDragDropEvent((e) => {
        const p = e.payload;
        // only real files from Finder (in-app drags don't use the native handler)
        if (p.type === "enter") setOver(p.paths.length > 0);
        else if (p.type === "over") {
        }
        else if (p.type === "leave") setOver(false);
        else if (p.type === "drop") {
          setOver(false);
          if (p.paths.length) importMusic(p.paths);
        }
      })
      .then((u) => (unlisten = u));
    return () => unlisten?.();
  }, []);
  if (!over) return null;
  return (
    <div className="drop-overlay">
      <div className="drop-box">
        <div className="drop-title">Drop to import</div>
      </div>
    </div>
  );
}

function Toast() {
  const t = useStore((s) => s.toast);
  const action = useStore((s) => s.toastAction);
  if (!t) return null;
  return (
    <div className="toast">
      {t}
      {action && (
        <button
          className="toast-action"
          onClick={() => {
            action.run();
            useStore.setState({ toast: null, toastAction: null });
          }}
        >
          {action.label}
        </button>
      )}
    </div>
  );
}

export default function App() {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey && e.key === ",") {
        e.preventDefault();
        useStore.getState().setShowPrefs(true);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  const waves = useLayout((s) => s.waves);
  const lowerH = useLayout((s) => s.lowerH);
  return (
    <div className="app">
      <TopBar />
      <SamplerPanel />
      {waves && (
        <div className="waves">
          <ScrollingWave deck={0} />
          <ScrollingWave deck={1} />
        </div>
      )}
      <div className={`decks ${lowerH != null ? "fill" : ""}`}>
        <Deck deck={0} />
        <Mixer />
        <Deck deck={1} />
      </div>
      <Splitter />
      <div className="lower" style={lowerH != null ? { flex: `0 0 ${lowerH}px`, minHeight: 0 } : undefined}>
        <Sidebar />
        <MainBrowser />
        <AIPanel />
      </div>
      <ConnectModal />
      <Preferences />
      <SegmentPicker />
      <DragGhost />
      <AICursor />
      <DropZone />
      <Toast />
    </div>
  );
}
