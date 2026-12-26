import { type ReactNode, useEffect, useRef, useState } from "react";
import { api, toast, useStore, type Platform, type RadioStatus, type StreamStatus } from "../lib/api";
import { Icon, Popover, type IconName } from "./ui";

const clock = (secs: number) => {
  const s = Math.floor(secs);
  const mm = `${Math.floor(s / 60) % 60}`.padStart(s >= 3600 ? 2 : 1, "0");
  return `${s >= 3600 ? `${Math.floor(s / 3600)}:` : ""}${mm}:${String(s % 60).padStart(2, "0")}`;
};
const mb = (bytes: number) => `${Math.round(bytes / 1e6)} MB`;

const remembered = () => {
  try {
    return localStorage.getItem("waddle.station") ?? "";
  } catch {
    return "";
  }
};

type Place = "logos" | Platform;
type PlaceInfo = { id: Place; name: string; color: string; icon: IconName; server?: string; key?: string };

/** Everywhere a mix can go live. server / key: what the field asks for (none: not needed). */
const PLACES: PlaceInfo[] = [
  { id: "logos", name: "Logos radio", color: "#e2e2dc", icon: "radio" },
  { id: "mixcloud", name: "Mixcloud", color: "#5000ff", icon: "video", key: "Stream key" },
  { id: "twitch", name: "Twitch", color: "#9146ff", icon: "video", key: "Stream key" },
  { id: "youtube", name: "YouTube", color: "#e62117", icon: "video", key: "Stream key" },
  { id: "kick", name: "Kick", color: "#3ecf2c", icon: "video", server: "Stream URL (rtmps://…)", key: "Stream key" },
  { id: "icecast", name: "Icecast", color: "#2f8cff", icon: "waves", server: "host:8000/mount", key: "Source password" },
  { id: "custom", name: "Other (RTMP)", color: "#6b7280", icon: "video", server: "rtmp://…", key: "Stream key" },
];

const STEP: Record<RadioStatus["step"], string> = {
  sound: "Starting the station",
  tor: "Getting a Tor address",
  join: "Joining the Logos network. Once only, can take 15 minutes.",
  announce: "Announcing the station",
};

const run = (p: Promise<unknown>) => p.catch((e) => toast(String(e), undefined, 8000));

function Err({ children }: { children?: ReactNode }) {
  return children ? <p className="radio-err">{children}</p> : null;
}

function Setup({ progress, onCancel }: { progress: number; onCancel: () => void }) {
  return (
    <>
      <progress max={100} value={progress} />
      <button className="radio-off" onClick={onCancel}>
        Cancel
      </button>
    </>
  );
}

function Logos({ r }: { r: RadioStatus }) {
  const [name, setName] = useState(remembered);
  const [secret, setSecret] = useState(false);
  const [password, setPassword] = useState("");
  const [removing, setRemoving] = useState(false);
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
  if (r.phase === "none")
    return r.installable === false ? (
      <>
        <p>Logos radio can't run on Windows yet: the Booth modules upstream ship only for macOS/Linux.</p>
        <Err>{r.error}</Err>
      </>
    ) : (
      <>
        <button className="radio-go" title="Takes about 800 MB on disk" onClick={() => run(api.radioSetup())}>
          Download <small>{mb(r.download)}, once</small>
        </button>
        <Err>{r.error}</Err>
      </>
    );
  if (r.phase === "setup") return <Setup progress={r.progress} onCancel={() => api.radioStop()} />;
  if (r.phase === "stopping") return <p>Stopping</p>;
  if (r.phase !== "ready")
    return (
      <>
        <div className="radio-now">
          <b>{r.name}</b>
          <span>{r.public ? "Public" : "Private"}</span>
        </div>
        <p>{r.phase === "live" ? (r.fingerprint ?? "On air") : STEP[r.step]}</p>
        <Err>{r.error}</Err>
        <button className="radio-off" onClick={() => api.radioStop()}>
          {r.phase === "live" ? "Go off air" : "Cancel"}
        </button>
      </>
    );
  if (removing)
    return (
      <>
        <p>The download and your station's identity are deleted.</p>
        <button className="radio-off danger" onClick={() => run(api.radioRemove())}>
          Remove
        </button>
        <button className="radio-link" onClick={() => setRemoving(false)}>
          Keep
        </button>
      </>
    );
  return (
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
      <Err>{r.error}</Err>
      <button className="radio-link" onClick={() => setRemoving(true)}>
        Remove download
      </button>
    </>
  );
}

function PlatformForm({ p, s }: { p: PlaceInfo & { id: Platform }; s: StreamStatus }) {
  const saved = s.saved[p.id];
  const [server, setServer] = useState(saved?.[0] ?? "");
  const [name, setName] = useState(saved?.[1] ?? "");
  const [key, setKey] = useState("");
  const mine = s.platform === p.id;
  // the remembered key belongs to the remembered address
  const keyKept = !!saved && server.trim() === saved[0];
  const ok = (!p.server || !!server.trim()) && (!!key.trim() || keyKept || p.id === "custom");
  const go = () => ok && run(api.streamStart(p.id, { server: server.trim(), key: key.trim(), name: name.trim() }).then(() => setKey("")));
  const enter = (e: { key: string }) => e.key === "Enter" && go();
  if (s.phase === "none")
    return s.download === 0 ? (
      <>
        <p>
          Streaming needs ffmpeg on this PC: install it with <code>winget install Gyan.FFmpeg</code>, then restart Waddle.
        </p>
        <Err>{s.error}</Err>
      </>
    ) : (
      <>
        <button className="radio-go" onClick={() => run(api.streamSetup())}>
          Download encoder <small>{mb(s.download)}, once</small>
        </button>
        <Err>{s.error}</Err>
      </>
    );
  if (s.phase === "setup") return <Setup progress={s.progress} onCancel={() => api.streamStop()} />;
  if (s.phase !== "ready" && mine)
    return (
      <>
        <p>{s.phase === "live" ? "On air" : s.phase === "reconnecting" ? "Connection lost. Reconnecting" : s.phase === "stopping" ? "Stopping" : "Connecting"}</p>
        {s.phase !== "stopping" && (
          <button className="radio-off" onClick={() => api.streamStop()}>
            {s.phase === "connecting" ? "Cancel" : "Go off air"}
          </button>
        )}
      </>
    );
  if (s.phase !== "ready") return <p>You're live on {PLACES.find((x) => x.id === s.platform)?.name}. Go off air there first.</p>;
  return (
    <>
      {p.server && <input value={server} placeholder={p.server} spellCheck={false} onChange={(e) => setServer(e.target.value)} onKeyDown={enter} autoFocus={!server} />}
      {p.id === "icecast" && <input value={name} maxLength={60} placeholder="Station name" onChange={(e) => setName(e.target.value)} onKeyDown={enter} />}
      <input type="password" autoComplete="off" value={key} placeholder={keyKept ? `${p.key} saved` : p.key} onChange={(e) => setKey(e.target.value)} onKeyDown={enter} autoFocus={!p.server && !saved} />
      <button className="radio-go" disabled={!ok} onClick={go}>
        Go live
      </button>
      {mine && <Err>{s.error}</Err>}
      {saved && (
        <button className="radio-link" onClick={() => run(api.streamForget(p.id).then(() => (setServer(""), setName(""))))}>
          Forget saved details
        </button>
      )}
    </>
  );
}

/** The Live button: pick where to go live. Logos radio and one platform can run side by side. */
export function LiveButton() {
  // the status comes 30× a second: only re-render when something shown here changes
  const key = useStore((s) => {
    const { radio: r, stream: t } = s.ui ?? {};
    if (!r || !t) return null;
    const round = <T extends { secs: number; progress: number }>(x: T) => ({ ...x, secs: Math.floor(x.secs), progress: Math.floor(x.progress * 100) });
    return JSON.stringify([round(r), round(t)]);
  });
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const [at, setAt] = useState<Place | null>(null);
  const [r, s] = key ? (JSON.parse(key) as [RadioStatus, StreamStatus]) : [null, null];
  const name = (id: Place | null | undefined) => PLACES.find((p) => p.id === id)?.name ?? "";

  const was = useRef([r?.phase, s?.phase]);
  useEffect(() => {
    const [r0, s0] = was.current;
    was.current = [r?.phase, s?.phase];
    if (r?.phase === "live" && r0 === "connecting") toast("On air on Logos radio");
    if (s?.phase === "live" && s0 === "connecting") toast(`On air on ${name(s.platform)}`);
    if (r?.phase === "ready" && r0 === "setup") toast("Logos radio is ready");
  }, [r?.phase, s?.phase]);
  useEffect(() => {
    if (r?.error && !menu) toast(`Logos radio: ${r.error}`, undefined, 10000);
  }, [r?.error]);
  useEffect(() => {
    if (s?.error && !menu) toast(`${name(s.platform) || "Streaming"}: ${s.error}`, undefined, 10000);
  }, [s?.error]);

  if (!r || !s || !(r.available || s.available)) return null;
  const idle = (p: string) => p === "none" || p === "ready";
  const live = [r, s].filter((x) => x.phase === "live");
  const label = live.length
    ? clock(Math.max(...live.map((x) => x.secs)))
    : r.phase === "setup" || s.phase === "setup"
      ? `${(s.phase === "setup" ? s : r).progress}%`
      : s.phase === "reconnecting"
        ? "Reconnecting"
        : [r, s].some((x) => x.phase === "stopping")
          ? "Stopping"
          : idle(r.phase) && idle(s.phase)
            ? "Live"
            : "Connecting";
  const places = PLACES.filter((p) => (p.id === "logos" ? r.available : s.available && (s.video !== false || p.id === "icecast")));
  const place = places.find((p) => p.id === at);
  const state = (p: PlaceInfo) => {
    const x = p.id === "logos" ? r : s.platform === p.id ? s : null;
    if (!x || idle(x.phase)) return null;
    return x.phase === "live" ? clock(x.secs) : x.phase === "setup" ? `${x.progress}%` : x.phase === "reconnecting" ? "Reconnecting" : x.phase === "stopping" ? "Stopping" : "Connecting";
  };
  return (
    <>
      <button
        className={`top-waves top-live ${live.length ? "live" : label !== "Live" ? "busy" : ""}`}
        title={live.length ? `On air: ${places.filter((p) => (p.id === "logos" ? r.phase : s.platform === p.id && s.phase) === "live").map((p) => p.name).join(", ")}` : "Go live"}
        onClick={(e) => {
          const b = e.currentTarget.getBoundingClientRect();
          setMenu({ x: b.right, y: b.bottom + 2 });
        }}
      >
        <Icon name="radio" size={14} />
        <span>{label}</span>
      </button>
      {menu && (
        <Popover x={menu.x} y={menu.y} width={250} onClose={() => (setMenu(null), setAt(null))}>
          {!place ? (
            <div className="live-list">
              {places.map((p) => (
                <button key={p.id} onClick={() => setAt(p.id)}>
                  <i style={{ background: p.color, color: p.id === "logos" ? "#111" : "#fff" }}>
                    <Icon name={p.icon} size={13} />
                  </i>
                  <b>{p.name}</b>
                  {state(p) && <span className={state(p)!.includes(":") ? "on" : ""}>{state(p)}</span>}
                  <Icon name="chevronRight" size={13} />
                </button>
              ))}
              {s.video === false && <p>Video platforms (Twitch, YouTube, Kick, Mixcloud) are macOS-only for now; Icecast works here.</p>}
              <p>Only stream music you have the rights to.</p>
            </div>
          ) : (
            <div className="radio-menu">
              <button className="radio-head" onClick={() => setAt(null)} title="All places">
                <Icon name="chevronLeft" size={14} />
                <b>{place.name}</b>
                {state(place) && <span>{state(place)}</span>}
              </button>
              {place.id === "logos" ? <Logos r={r} /> : <PlatformForm key={place.id} p={place as PlaceInfo & { id: Platform }} s={s} />}
            </div>
          )}
        </Popover>
      )}
    </>
  );
}
