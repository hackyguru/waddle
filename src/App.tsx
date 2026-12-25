import { KeysHelp, useDeckKeys } from "./components/Keys";
import { Palette, usePalette } from "./components/Palette";
import { useEffect, useRef, useState, type CSSProperties, type PointerEvent as RPointerEvent } from "react";
import { SamplerPanel, useSamplerOpen } from "./components/Sampler";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, toast, importMusic, IMPORT_EXTENSIONS, useArtwork, usePlaylists, useStore } from "./lib/api";
import { ScrollingWave } from "./components/Waveforms";
import { Deck } from "./components/Deck";
import { Mixer, MixPointMenu } from "./components/Mixer";
import { Browser, Sidebar } from "./components/Browser";
import { AudiusBrowser } from "./components/AudiusBrowser";
import { AIPanel } from "./components/AIPanel";
import { LiveButton } from "./components/Live";
import { Welcome } from "./components/Welcome";
import { Preferences } from "./components/Preferences";
import { Icon, Popover, pressable } from "./components/ui";
import { SegmentPicker } from "./components/SegmentPicker";
import { sendToDeck, useDrag } from "./lib/drag";
import { useLayout, useSetEnd } from "./lib/layout";
import { AICursor, borrowedView } from "./components/AICursor";

function MainBrowser() {
  const view = useStore((s) => s.view);
  return view === "audius" ? <AudiusBrowser /> : <Browser />;
}

// remember the library view for next time (not one the AI cursor borrowed for a moment)
useStore.subscribe((s, prev) => {
  if (s.view === prev.view || borrowedView() != null) return;
  try {
    localStorage.setItem("waddle.view", s.view);
  } catch {
    /* not remembered */
  }
});

function DragGhost() {
  const p = useDrag((s) => s.p);
  const x = useDrag((s) => s.x);
  const y = useDrag((s) => s.y);
  const over = useDrag((s) => s.over);
  const art = useArtwork(p?.kind === "track" ? p.id : undefined);
  const pls = usePlaylists((s) => s.list);
  if (!p) return null;
  const [kind, d, i] = over?.split(":") ?? [];
  // a dragged playlist lands on another playlist in the sidebar, or on AI Queue (its songs join)
  const target = p.kind === "plitem" && !(kind === "aiq" && d == null) && (kind !== "pl" || i != null || Number(d) === p.id) ? null :
    kind === "deck" || kind === "queue"
      ? `Deck ${Number(d) + 1}`
      : kind === "pl"
        ? (pls.find((x) => x.id === Number(d))?.name ?? "Playlist")
        : kind === "ai"
          ? "AI DJ · next"
          : kind === "aiq"
            ? "AI Queue"
            : null;
  return (
    <div className={`drag-ghost ${target ? "has-target" : ""} ${kind === "deck" || kind === "queue" ? `to-${d}` : ""}`} style={{ left: x + 14, top: y + 10 }}>
      {art ? <img src={art} alt="" /> : <Icon name="note" size={12} />}
      <span className="dg-label">{p.label}</span>
      {target && (
        <span className="dg-target">
          <Icon name="right" size={11} /> {target}
        </span>
      )}
    </div>
  );
}

function Clock() {
  const [t, setT] = useState(new Date());
  useEffect(() => {
    const i = setInterval(() => setT(new Date()), 1000);
    return () => clearInterval(i);
  }, []);
  // how long the set has been running: from the first song that played
  // (a gap of half an hour between songs starts a new set)
  const t0 = useStore((s) => {
    const at = s.ui?.history_at;
    if (!at?.length || !s.ui?.engine.decks.some((d) => d.playing)) return null;
    let k = at.length - 1;
    while (k > 0 && at[k] - at[k - 1] < 1800) k--;
    return at[k];
  });
  const set = t0 != null ? Math.max(0, Math.floor(t.getTime() / 1000 - t0)) : null;
  const fmt = (x: number) => {
    const h = Math.floor(x / 3600);
    const m = Math.floor((x % 3600) / 60);
    return h ? `${h}:${String(m).padStart(2, "0")}` : `${m}m`;
  };
  // an end time for the set: the AI DJ is asked to pace it to finish then
  const endAt = useSetEnd((s) => s.at);
  const setEndAt = (at: number | null) => useSetEnd.setState({ at });
  const [endMenu, setEndMenu] = useState<{ x: number; y: number } | null>(null);
  // a new set forgets the old end time
  useEffect(() => {
    if (endAt && t0 != null && t0 > endAt) setEndAt(null);
  }, [t0, endAt]);
  const hhmm = (sec: number) => new Date(sec * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const finishIn = (mins: number) => {
    const at = Math.round(Date.now() / 1000 + mins * 60);
    setEndAt(at);
    setEndMenu(null);
    // only an AI set is told (asking with none running would start one)
    if (useStore.getState().ui?.autopilot)
      api
        .aiBrief(`Finish the set by ${hhmm(at)} (about ${mins} minutes from now): pace it, peak around two-thirds of the way, then wind down so the last song ends close to ${hhmm(at)}.`)
        .catch((e) => toast(String(e)));
    else toast(`Set ends at ${hhmm(at)}`);
  };
  const openEnd = (el: HTMLElement) => {
    const r = el.getBoundingClientRect();
    setEndMenu({ x: r.right + 60, y: r.bottom + 4 });
  };
  const left = endAt != null && set != null ? endAt - Math.floor(t.getTime() / 1000) : null;
  return (
    <>
      {set != null && (
        <span
          className={`set-time ${left != null && left < 600 ? "ending" : ""}`}
          title={`Set started ${hhmm(t0!)}${endAt ? ` · ends at ${hhmm(endAt)}` : ""}\nClick: when to finish`}
          {...pressable(() => openEnd(document.activeElement as HTMLElement))}
          onClick={(e) => openEnd(e.currentTarget)}
        >
          <Icon name="clock" size={11} />
          {fmt(set)}
          {left != null && <span className="set-left">{left >= 0 ? `· ${fmt(left)} left` : `· ${fmt(-left)} over`}</span>}
        </span>
      )}
      {endMenu && (
        <Popover x={endMenu.x} y={endMenu.y} width={200} onClose={() => setEndMenu(null)}>
          <div className="sm-title">Finish the set</div>
          {[30, 60, 90, 120].map((m) => (
            <button key={m} onClick={() => finishIn(m)}>
              <Icon name="clock" />
              In {m < 60 ? `${m} min` : m === 60 ? "1 hour" : `${m / 60} hours`}
              <small>at {hhmm(Math.round(Date.now() / 1000 + m * 60))}</small>
            </button>
          ))}
          {endAt && (
            <button
              onClick={() => {
                setEndAt(null);
                setEndMenu(null);
                if (useStore.getState().ui?.autopilot) api.aiBrief("No fixed end time any more — keep the set going.").catch((e) => toast(String(e)));
              }}
            >
              <Icon name="x" />
              No end time
            </button>
          )}
        </Popover>
      )}
      <span className="clock">{t.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}</span>
    </>
  );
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
  return (
    <span className="ctl-chip" title="MIDI controller connected">
      <Icon name="sliders" size={12} /> {name}
    </span>
  );
}

function RecButton() {
  const rec = useStore((s) => s.ui?.recording ?? null);
  const video = useStore((s) => !!s.ui?.recording_video);
  const render = useStore((s) => s.ui?.video_render ?? null);
  const [menu, setMenu] = useState(false);
  const [busy, setBusy] = useState(false);
  const secs = rec ? Math.floor(rec[1]) : 0;
  const t = `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`;
  useEffect(() => {
    if (!menu) return;
    const close = (e: PointerEvent) => !(e.target as Element).closest?.(".rec-wrap") && setMenu(false);
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setMenu(false);
    window.addEventListener("pointerdown", close);
    window.addEventListener("keydown", esc);
    return () => {
      window.removeEventListener("pointerdown", close);
      window.removeEventListener("keydown", esc);
    };
  }, [menu]);
  const saved = (what: string, len: string) => (p: string) => toast(`${what} saved (${len})`, { label: "Show in Finder", run: () => api.revealFile(p) }, 8000);
  const run = (p: Promise<unknown>) => {
    setBusy(true);
    p.catch((e) => toast(String(e), undefined, 10000)).finally(() => setBusy(false));
  };
  const click = () => {
    if (render != null) return setMenu((m) => !m);
    if (busy) return;
    if (rec && video) run(api.recordVideo(false).then(saved("Video", t)));
    else if (rec) run(api.record(false).then(saved("Mix", t)));
    else setMenu((m) => !m);
  };
  const start = (kind: "audio" | "video") => {
    setMenu(false);
    run(kind === "audio" ? api.record(true) : api.recordVideo(true));
  };
  const label = render != null ? `Rendering ${Math.floor(render * 100)}%` : rec ? t : "Rec";
  return (
    <span className="rec-wrap">
      <button
        className={`rec-btn ${rec ? "on" : ""} ${render != null ? "rendering" : ""}`}
        data-ai="rec"
        title={render != null ? "Making the video" : rec ? "Stop and save" : "Record the mix"}
        onClick={click}
        style={render != null ? ({ "--p": `${render * 100}%` } as React.CSSProperties) : undefined}
      >
        <span className="dot" />
        {video && rec && <span className="rec-kind">Video</span>}
        {label}
      </button>
      {menu && (
        <div className="rec-menu" role="menu">
          {render != null ? (
            <button
              role="menuitem"
              onClick={() => {
                setMenu(false);
                api.cancelVideo();
              }}
            >
              <b>Cancel video</b>
            </button>
          ) : (
            <>
              <button role="menuitem" onClick={() => start("audio")}>
                <Icon name="waves" size={14} />
                <b>Audio</b>
                <span>WAV</span>
              </button>
              <button role="menuitem" onClick={() => start("video")}>
                <Icon name="video" size={14} />
                <b>Video</b>
                <span>MP4</span>
              </button>
            </>
          )}
        </div>
      )}
    </span>
  );
}

function TopBar() {
  const ui = useStore((s) => s.ui);
  const samplerOpen = useSamplerOpen((s) => s.open);
  const master = ui ? ui.engine.decks[ui.engine.master] : null;
  const tr = ui?.engine.transition;
  return (
    <div className="topbar" data-tauri-drag-region>
      <div className="brand">
        <img src="/penguin.svg" alt="" />
        <span>Waddle</span>
      </div>
      <div className="top-center">
        <div className="master-bpm">
          <span className="lbl">Master</span>
          {master?.track_id && (
            <span className={`m-deck d${ui!.engine.master}`} title={`Deck ${ui!.engine.master + 1} sets the tempo`}>
              {ui!.engine.master + 1}
            </span>
          )}
          <span className="val">{master?.track_id && master.bpm > 0 ? master.bpm.toFixed(2) : "---.--"}</span>
          <span className="lbl">BPM</span>
        </div>
        {ui?.autopilot && <div className="pill auto">Autopilot</div>}
        {tr?.state === "running" && <div className="pill mixing" title={`Mixing · ${tr.style.replace("_", " ")}`}>
            Mixing<span className="pill-sub"> · {tr.style.replace("_", " ")}</span>
          </div>}
      </div>
      <button className="top-search" onClick={() => usePalette.setState({ open: true, deck: undefined })} title="Search songs and actions">
        <Icon name="search" size={13} />
        <span>Search</span>
        <kbd>⌘K</kbd>
      </button>
      <button
        className={`top-sampler ${samplerOpen ? "on" : ""}`}
        data-ai="sampler-open"
        onClick={() => useSamplerOpen.setState({ open: !samplerOpen })}
        title="Sampler — 16 pads of one-shots and loops, on the beat"
      >
        <Icon name="grid" size={13} />
        Sampler
      </button>
      <RecButton />
      <LiveButton />
      <WavesToggle />
      <div className="top-right">
        <ControllerChip />
        <span className="out" title="Audio output">
          <Icon name="speaker" size={13} /> {ui?.engine.output || "…"}
          {ui?.engine.cue_out && (
            <>
              {" · "}
              <Icon name="headphones" size={12} />
            </>
          )}
        </span>
        <Clock />
        <button className="icon-btn" title="Preferences (⌘,)" onClick={() => useStore.getState().setShowPrefs(true)}>
          <Icon name="settings" size={15} />
        </button>
      </div>
    </div>
  );
}

/** True while the window is at least `px` wide. */
function useWide(px: number) {
  const q = `(min-width: ${px}px)`;
  const [on, setOn] = useState(() => window.matchMedia(q).matches);
  useEffect(() => {
    const m = window.matchMedia(q);
    const f = () => setOn(m.matches);
    m.addEventListener("change", f);
    return () => m.removeEventListener("change", f);
  }, [q]);
  return on;
}

function useWinW() {
  const [w, setW] = useState(window.innerWidth);
  useEffect(() => {
    const f = () => setW(window.innerWidth);
    window.addEventListener("resize", f);
    return () => window.removeEventListener("resize", f);
  }, []);
  return w;
}

function useWinH() {
  const [h, setH] = useState(window.innerHeight);
  useEffect(() => {
    const f = () => setH(window.innerHeight);
    window.addEventListener("resize", f);
    return () => window.removeEventListener("resize", f);
  }, []);
  return h;
}

function WavesToggle() {
  const on = useLayout((s) => s.waves);
  return (
    <button
      className={`top-waves ${on ? "on" : ""}`}
      onClick={() => useLayout.setState({ waves: !on })}
      title={on ? "Hide the big waveforms — more room for the decks and library" : "Show the big scrolling waveforms"}
    >
      <Icon name="waves" size={14} />
      Waves
    </button>
  );
}

/** Drag to give the library more or less height; double-click for automatic. */
function Splitter() {
  const drag = (e: RPointerEvent<HTMLDivElement>) => {
    const lower = document.querySelector<HTMLElement>(".main > .lower");
    if (!lower) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    const y0 = e.clientY;
    const h0 = lower.getBoundingClientRect().height;
    const el = e.currentTarget;
    const move = (ev: PointerEvent) => {
      const max = window.innerHeight - 160;
      useLayout.setState({
        lowerH: Math.round(Math.max(190, Math.min(max, h0 + (y0 - ev.clientY)))),
      });
    };
    const up = () => {
      el.removeEventListener("pointermove", move);
      el.removeEventListener("pointerup", up);
      el.removeEventListener("pointercancel", up);
      el.removeEventListener("lostpointercapture", up);
      el.classList.remove("dragging");
    };
    el.classList.add("dragging");
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
    el.addEventListener("lostpointercapture", up);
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

/** Drag the docked AI panel's edge to make it wider or narrower; double-click for automatic. */
function AISplitter() {
  const drag = (e: RPointerEvent<HTMLDivElement>) => {
    const panel = document.querySelector<HTMLElement>(".workspace > .ai-panel");
    if (!panel) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    const x0 = e.clientX;
    const w0 = panel.getBoundingClientRect().width;
    const el = e.currentTarget;
    const move = (ev: PointerEvent) => {
      const max = Math.round(window.innerWidth * 0.45);
      useLayout.setState({ aiW: Math.round(Math.max(300, Math.min(max, w0 + (x0 - ev.clientX)))) });
    };
    const up = () => {
      el.removeEventListener("pointermove", move);
      el.removeEventListener("pointerup", up);
      el.removeEventListener("pointercancel", up);
      el.removeEventListener("lostpointercapture", up);
      el.classList.remove("dragging");
    };
    el.classList.add("dragging");
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
    el.addEventListener("lostpointercapture", up);
  };
  return (
    <div
      className="splitter v"
      onPointerDown={drag}
      onDoubleClick={() => useLayout.setState({ aiW: null })}
      title="Drag to resize the AI panel · double-click to reset"
    />
  );
}

function ConnectModal() {
  const show = useStore((s) => s.showConnect);
  const setShow = useStore((s) => s.setShowConnect);
  const [info, setInfo] = useState<{
    mcp_url: string;
    claude_path: string | null;
    command: string;
    ai_provider: string;
    opencode_command: string;
    opencode_path: string | null;
    openai_configured: boolean;
    openai_compatible_configured: boolean;
  } | null>(null);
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
  const isApi = !!info && (info.ai_provider === "openai" || info.ai_provider === "openai_compatible");
  const isNone = !!info && info.ai_provider === "none";
  const aiPath = info?.ai_provider === "opencode" ? info?.opencode_path : info?.claude_path;
  const apiOk = info?.ai_provider === "openai" ? info?.openai_configured : info?.openai_compatible_configured;
  const aiName = !info ? "AI" : info.ai_provider === "opencode" ? "OpenCode" : info.ai_provider === "openai" ? "OpenAI API" : info.ai_provider === "openai_compatible" ? "OpenAI-compatible endpoint" : info.ai_provider === "none" ? "No AI" : "Claude Code";
  const statusClass = isNone ? "status" : `status ${isApi ? (apiOk ? "ok" : "bad") : aiPath ? "ok" : "bad"}`;
  const statusLabel = isNone ? "skipped" : isApi ? (apiOk ? "configured" : "not configured") : aiPath ? "found" : "not found";
  return (
    <div className="modal-bg" onClick={() => setShow(false)}>
      <div className="modal" onClick={(e) => e.stopPropagation()}>
        <div className="modal-title">Connect your AI</div>
        <div className="step">
          <div className="step-h">
            <b>1. {aiName}</b>
            {info && (
              <span className={statusClass}>{statusLabel}</span>
            )}
          </div>
          <div className="dim small">
            {!info
              ? "Checking your AI setup…"
              : isApi
              ? apiOk
                ? "Waddle calls the API directly — no CLI or MCP setup needed for the AI DJ itself."
                : "Add the endpoint details and model in Preferences → AI."
              : isNone
                ? "No AI is selected — mix manually, or pick a provider in Preferences → AI."
              : aiPath
                ? `Using ${aiPath}. The AI DJ panel runs it with your own login — no API key needed.`
                : info.ai_provider === "opencode"
                  ? "Install OpenCode (https://opencode.ai), then re-detect."
                  : "Install Claude Code, sign in once in a terminal, then re-detect."}
          </div>
          {info && !isApi && (isNone ? (
            <button
              className="btn small"
              onClick={() => {
                setShow(false);
                useStore.setState({ prefsTab: "ai", showPrefs: true });
              }}
            >
              Choose in Preferences
            </button>
          ) : (
            <button className="btn small" onClick={() => api.redetectClaude().then(() => api.connectionInfo().then(setInfo))}>
              Re-detect
            </button>
          ))}
        </div>
        {info && !isApi && !isNone && (
        <div className="step">
          <div className="step-h">
            <b>{info.ai_provider === "opencode" ? "2. Drive it from your own OpenCode session" : "2. Drive it from your own Claude Code session"}</b>
          </div>
          <div className="code" onClick={() => info && copy(info.command, "cmd")}>
            {info?.ai_provider === "opencode" ? info?.opencode_command : info?.command}
            <span className={`copy ${copied === "cmd" ? "done" : ""}`}>
              <Icon name={copied === "cmd" ? "check" : "copy"} size={12} />
              {copied === "cmd" ? "Copied" : "Copy"}
            </span>
          </div>
        </div>
        )}
        <div className="step">
          <div className="step-h">
            <b>{isApi || isNone ? "2" : "3"}. Any other MCP client</b>
          </div>
          <pre className="code" onClick={() => copy(json, "json")}>
            {json}
            <span className={`copy ${copied === "json" ? "done" : ""}`}>
              <Icon name={copied === "json" ? "check" : "copy"} size={12} />
              {copied === "json" ? "Copied" : "Copy"}
            </span>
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

/** Which deck a Finder drop is over (the webview reports device pixels). */
function deckAt(pos: { x: number; y: number }): number | null {
  // macOS reports the drop point in window points (not device pixels), despite the type
  const k = (/Mac/.test(navigator.userAgent) ? 1 : window.devicePixelRatio) * useLayout.getState().zoom;
  for (const el of document.elementsFromPoint(pos.x / k, pos.y / k)) {
    const d = (el as HTMLElement).closest?.("[data-drop^='deck:']")?.getAttribute("data-drop");
    if (d) return Number(d.split(":")[1]);
  }
  return null;
}

/** Once a dropped file is in the library and analyzed, load it on the deck. */
async function loadWhenReady(path: string, deck: number) {
  const name = path.split("/").pop() ?? path;
  const t0 = Date.now();
  while (Date.now() - t0 < 120_000) {
    const t = useStore.getState().tracks.find((x) => x.path === path);
    if (!t && Date.now() - t0 > 3000) return; // it didn't import (the toast said why)
    if (t?.status === "ok") return sendToDeck(deck, t.id, null, true);
    // a failed song dropped again is analyzed again: give the refresh a moment first
    if (t?.status === "error" && Date.now() - t0 > 3000) return toast(`Couldn't analyze ${name}`);
    await new Promise((r) => setTimeout(r, 600));
  }
  toast(`${name} is still being analyzed — load it from the library when it's ready`);
}

function DropZone() {
  const [over, setOver] = useState<false | "lib" | number>(false);
  // only a single song can go onto a deck (several files, folders and playlists just import)
  const oneSong = useRef(false);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let dead = false;
    getCurrentWebview()
      .onDragDropEvent((e) => {
        const p = e.payload;
        // only real files from Finder (in-app drags don't use the native handler)
        if (p.type === "enter") {
          oneSong.current = p.paths.length === 1 && IMPORT_EXTENSIONS.includes(p.paths[0].split(".").pop()?.toLowerCase() ?? "");
          setOver(p.paths.length > 0 ? ((oneSong.current ? deckAt(p.position) : null) ?? "lib") : false);
        } else if (p.type === "over") setOver((o) => (o === false ? o : oneSong.current ? (deckAt(p.position) ?? "lib") : "lib"));
        else if (p.type === "leave") setOver(false);
        else if (p.type === "drop") {
          setOver(false);
          if (!p.paths.length) return;
          // one song dropped on a deck: import it and put it there
          const deck = oneSong.current ? deckAt(p.position) : null;
          importMusic(p.paths).then(() => deck != null && loadWhenReady(p.paths[0], deck));
        }
      })
      // unmounted before the listener arrived (StrictMode): drop it, or every Finder drop imports twice
      .then((u) => (dead ? u() : (unlisten = u)));
    return () => {
      dead = true;
      unlisten?.();
    };
  }, []);
  if (over === false) return null;
  return (
    <div className={`drop-overlay ${typeof over === "number" ? `on-deck d${over}` : ""}`}>
      <div className="drop-box">
        <div className="drop-title">{typeof over === "number" ? `Drop to play on Deck ${over + 1}` : "Drop to import"}</div>
      </div>
    </div>
  );
}

function Toast() {
  const t = useStore((s) => s.toast);
  const action = useStore((s) => s.toastAction);
  if (!t) return null;
  return (
    <div className="toast" key={t}>
      <span className="toast-text">{t}</span>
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

/** The window title names the song on air (seen in Mission Control, the Window menu and ⌘-Tab). */
function useOnAirTitle() {
  const title = useStore((s) => {
    const e = s.ui?.engine;
    const d = e?.decks[e.master];
    const t = d?.playing && d.track_id != null ? s.byId.get(d.track_id) : null;
    return t ? `${t.title}${t.artist ? ` — ${t.artist}` : ""} · Waddle` : "Waddle";
  });
  useEffect(() => {
    try {
      getCurrentWindow().setTitle(title).catch(() => {});
    } catch {
      /* not running inside the app window */
    }
  }, [title]);
}

/** Interface size: the webview's own zoom, so every pointer and layout measure stays right. */
function useZoom() {
  const zoom = useLayout((s) => s.zoom);
  useEffect(() => {
    try {
      getCurrentWebview().setZoom(zoom).catch(() => {});
    } catch {
      /* not running inside the app window */
    }
  }, [zoom]);
}

export default function App() {
  useDeckKeys();
  useOnAirTitle();
  useZoom();
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey && e.key === ",") {
        e.preventDefault();
        useStore.getState().setShowPrefs(true);
      }
      // Escape closes the top-most dialog (menus, the palette and the lyrics panel close themselves)
      if (e.key === "Escape" && !e.defaultPrevented && !document.body.classList.contains("dragging") && !document.querySelector(".stem-menu, .rec-menu, .pal-bg, .lyrics-panel, .seg-wave")) {
        const st = useStore.getState();
        if (st.showPrefs) st.setShowPrefs(false);
        else if (st.showConnect) st.setShowConnect(false);
        else if (useSamplerOpen.getState().open && !(e.target as HTMLElement | null)?.closest?.("input, textarea")) useSamplerOpen.setState({ open: false });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  const waves = useLayout((s) => s.waves);
  const docked = useWide(1380);
  const savedLowerH = useLayout((s) => s.lowerH);
  const lib = useLayout((s) => s.lib);
  // a height saved on a bigger screen must still leave the decks room in this window
  const winH = useWinH();
  const aiW = useLayout((s) => s.aiW);
  const aiMin = useLayout((s) => s.aiMin);
  const winW = useWinW();
  const lowerH = savedLowerH != null ? Math.max(190, Math.min(savedLowerH, winH - 340)) : null;
  return (
    <div className="app">
      <TopBar />
      <SamplerPanel />
      <Palette />
      <MixPointMenu />
      <KeysHelp />
      <div className="workspace" style={aiW != null ? ({ "--ai-w": `${Math.min(aiW, Math.round(winW * 0.45))}px` } as CSSProperties) : undefined}>
        <div className="main">
          {waves && (
            <div className="waves">
              <ScrollingWave deck={0} />
              <ScrollingWave deck={1} />
            </div>
          )}
          <div className={`decks ${lib ? "fill" : ""}`}>
            <Deck deck={0} />
            <Mixer />
            <Deck deck={1} />
          </div>
          {lib && <Splitter />}
          {lib && <div className={`lower ${docked ? "docked" : ""}`} style={{ flex: `0 0 ${lowerH ?? Math.round(Math.min(420, Math.max(240, winH * 0.36)))}px`, minHeight: 0 }}>
            <Sidebar />
            <MainBrowser />
            {!docked && <AIPanel />}
          </div>}
          {!lib && (
            <button className="lib-show" onClick={() => useLayout.setState({ lib: true })} title="Show the library">
              <Icon name="up" size={13} /> Library <kbd>H</kbd>
            </button>
          )}
        </div>
        {docked && !aiMin && <AISplitter />}
        {docked && <AIPanel />}
      </div>
      <ConnectModal />
      <Welcome />
      <Preferences />
      <SegmentPicker />
      <DragGhost />
      <AICursor />
      <DropZone />
      <Toast />
    </div>
  );
}
