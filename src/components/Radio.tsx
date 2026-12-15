import { useEffect, useRef, useState } from "react";
import { api, toast, useStore } from "../lib/api";
import { Icon, Popover } from "./ui";

const clock = (secs: number) => {
  const s = Math.floor(secs);
  const mm = `${Math.floor(s / 60) % 60}`.padStart(s >= 3600 ? 2 : 1, "0");
  return `${s >= 3600 ? `${Math.floor(s / 3600)}:` : ""}${mm}:${String(s % 60).padStart(2, "0")}`;
};

const remembered = () => {
  try {
    return localStorage.getItem("waddle.station") ?? "";
  } catch {
    return "";
  }
};

/** Put the mix on air as a Logos radio station (Booth). Hidden where Booth has no build. */
export function RadioButton() {
  // the status comes 30× a second: only re-render when something shown here changes
  const key = useStore((s) => (s.ui?.radio ? JSON.stringify({ ...s.ui.radio, secs: Math.floor(s.ui.radio.secs), progress: Math.floor(s.ui.radio.progress * 100) }) : null));
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const [name, setName] = useState(remembered);
  const [secret, setSecret] = useState(false);
  const [password, setPassword] = useState("");
  const [removing, setRemoving] = useState(false);
  const r = key ? (JSON.parse(key) as NonNullable<NonNullable<ReturnType<typeof useStore.getState>["ui"]>["radio"]>) : null;
  const phase = r?.phase;
  const error = r?.error;

  const before = useRef(phase);
  useEffect(() => {
    const was = before.current;
    before.current = phase;
    if (phase === "live" && was === "connecting") toast(`On air: ${r?.name}`);
    if (phase === "ready" && was === "setup") toast("Logos radio is ready");
  }, [phase]);
  useEffect(() => {
    if (error && !menu) toast(`Logos radio: ${error}`, undefined, 10000);
  }, [error]);

  if (!r?.available) return null;
  const onAir = phase === "starting" || phase === "connecting" || phase === "live";
  const label =
    phase === "setup" ? `${r.progress}%` : phase === "live" ? clock(r.secs) : onAir ? "Connecting" : phase === "stopping" ? "Stopping" : "Live";
  const run = (p: Promise<unknown>) => p.catch((e) => toast(String(e), undefined, 8000));
  const ok = !!name.trim() && (!secret || !!password.trim());
  const go = () => {
    if (!ok) return;
    try {
      localStorage.setItem("waddle.station", name.trim());
    } catch {
      /* not remembered */
    }
    run(api.radioStart(name.trim(), secret ? password : undefined));
  };
  return (
    <>
      <button
        className={`top-waves top-live ${phase === "live" ? "live" : onAir || phase === "setup" ? "busy" : ""}`}
        title={phase === "live" ? `On air: ${r.name}` : "Go live on Logos radio"}
        onClick={(e) => {
          const b = e.currentTarget.getBoundingClientRect();
          setMenu({ x: b.right, y: b.bottom + 2 });
        }}
      >
        <Icon name="radio" size={14} />
        <span>{label}</span>
      </button>
      {menu && (
        <Popover x={menu.x} y={menu.y} width={250} onClose={() => (setMenu(null), setRemoving(false))}>
          <div className="radio-menu">
            <div className="radio-head">
              <b>{onAir ? r.name : "Logos radio"}</b>
              {phase === "ready" && (
                <button className="radio-del" title="Remove the download" onClick={() => setRemoving(!removing)}>
                  <Icon name="trash" size={13} />
                </button>
              )}
              {onAir && <span>{r.public ? "Public" : "Private"}</span>}
            </div>
            {phase === "none" && (
              <button className="radio-go" title="Takes about 800 MB on disk" onClick={() => run(api.radioSetup())}>
                Download <small>{Math.round(r.download / 1e6)} MB, once</small>
              </button>
            )}
            {phase === "setup" && (
              <>
                <progress max={100} value={r.progress} />
                <button className="radio-off" onClick={() => api.radioStop()}>
                  Cancel
                </button>
              </>
            )}
            {phase === "ready" && removing && (
              <>
                <p>The download and your station's identity are deleted.</p>
                <button
                  className="radio-off danger"
                  onClick={() => {
                    setRemoving(false);
                    run(api.radioRemove());
                  }}
                >
                  Remove
                </button>
              </>
            )}
            {phase === "ready" && !removing && (
              <>
                <input value={name} maxLength={60} placeholder="Station name" onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && go()} autoFocus={!name} />
                <div className="radio-who">
                  <button className={secret ? "" : "on"} title="Anyone on Logos radio can listen" onClick={() => setSecret(false)}>
                    Public
                  </button>
                  <button className={secret ? "on" : ""} title="Only people with the station name and password" onClick={() => setSecret(true)}>
                    Private
                  </button>
                </div>
                {secret && <input value={password} placeholder="Password for listeners" onChange={(e) => setPassword(e.target.value)} onKeyDown={(e) => e.key === "Enter" && go()} autoFocus />}
                <button className="radio-go" disabled={!ok} onClick={go}>
                  Go live
                </button>
              </>
            )}
            {onAir && (
              <>
                <p>{phase === "live" ? (r.fingerprint ?? "On air") : "Connecting. The first time takes a few minutes."}</p>
                <button className="radio-off" onClick={() => api.radioStop()}>
                  {phase === "live" ? "Go off air" : "Cancel"}
                </button>
              </>
            )}
            {phase === "stopping" && <p>Stopping</p>}
            {error && <p className="radio-err">{error}</p>}
          </div>
        </Popover>
      )}
    </>
  );
}
