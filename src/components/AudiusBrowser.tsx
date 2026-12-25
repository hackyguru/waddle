import { useMemo } from "react";
import { AudiusTrack, fmtTime, toast, useStore } from "../lib/api";
import { addAudius, ensureAudius, searchAll, searchAudius } from "../lib/audius";
import { beginDrag, sendToDeck } from "../lib/drag";
import { Hl, Icon } from "./ui";

/** Search Audius and use its tracks like local ones: drag onto a deck, 1 / 2, a segment. */
/** One-tap starting points for browsing. */
/** What's hot on Audius this week, overall or in a genre (as Audius names it). */
const TRENDING: [string, string][] = [
  ["Trending", "trending"],
  ["Trending D&B", "trending: Drum & Bass"],
  ["Trending house", "trending: House"],
  ["Trending techno", "trending: Techno"],
  ["Trending electronic", "trending: Electronic"],
];
const GENRES = ["liquid dnb", "deep house", "techno", "melodic house", "dubstep", "lo-fi", "garage", "afro house", "disco", "trance", "jungle", "hip hop"];

export function AudiusBrowser() {
  const q = useStore((s) => s.audiusQuery);
  const results = useStore((s) => s.audiusResults);
  const loading = useStore((s) => s.audiusLoading);
  const shownFor = useStore((s) => s.audiusFor);
  const adding = useStore((s) => s.audiusAdding);
  const tracks = useStore((s) => s.tracks);
  const srcTab = useStore((s) => s.audiusSrc);
  const hlWords = useMemo(() => (/^trending\b/i.test(shownFor) ? [] : shownFor.toLowerCase().split(/\s+/).filter(Boolean)), [shownFor]);

  const samples = useStore((s) => s.audiusSamples);
  const minSecs = samples ? 1 : 30;
  const doSearch = (qq: string, imm = false) => (srcTab === "all" ? searchAll(qq, imm, minSecs) : searchAudius(qq, imm, srcTab, minSecs));
  const inLib = useMemo(() => {
    const m = new Map<string, { id: number; status: string }>();
    for (const t of tracks) {
      if (t.path.startsWith("audius://")) m.set(t.path.slice(9), { id: t.id, status: t.status });
      else if (t.path.startsWith("ia://")) m.set(`ia:${t.path.slice(5)}`, { id: t.id, status: t.status });
      else if (t.path.startsWith("jam://")) m.set(`jam:${t.path.slice(6)}`, { id: t.id, status: t.status });
      else if (t.path.startsWith("yt://")) m.set(`yt:${t.path.slice(5)}`, { id: t.id, status: t.status });
    }
    return m;
  }, [tracks]);

  const toDeck = async (deck: number, t: AudiusTrack) => {
    try {
      const id = await ensureAudius(t);
      await sendToDeck(deck, id);
    } catch (e) {
      toast(String(e));
    }
  };
  const segment = async (t: AudiusTrack) => {
    try {
      const id = await ensureAudius(t);
      useStore.setState({ segTrack: id, segEdit: null });
    } catch (e) {
      toast(String(e));
    }
  };

  return (
    <div className="browser audius">
      <div className="browser-bar">
        <input
          aria-label="Search free music sources"
          data-ai="audius-search"
          className="search"
          autoFocus
          placeholder={srcTab === "all" ? "Search Audius, Archive.org and Jamendo" : srcTab === "ia" ? "Search the Internet Archive" : srcTab === "jam" ? "Search Jamendo" : srcTab === "yt" ? "Search YouTube" : "Search Audius"}
          value={q}
          onChange={(e) => doSearch(e.target.value, false)}
          onKeyDown={(e) => {
            if (e.key === "Enter") doSearch(q, true);
            if (e.key === "Escape") {
              e.stopPropagation();
              if (q) doSearch("", true);
              else e.currentTarget.blur();
            }
          }}
        />
        {q && (
          <button className="search-x" aria-label="Clear search" title="Clear (esc)" onClick={() => doSearch("", true)}>
            <Icon name="x" size={12} />
          </button>
        )}
        <div className="browser-count">{loading ? "searching…" : shownFor ? `${results.length} on ${srcTab === "all" ? "all sources" : srcTab === "ia" ? "archive.org" : srcTab === "jam" ? "Jamendo" : srcTab === "yt" ? "YouTube" : "Audius"}` : ""}</div>
        {(["all", "audius", "ia", "jam", "yt"] as const).map((s) => (
          <button key={s} className="genre-chip" aria-pressed={srcTab === s} data-ai={`src-${s}`} style={srcTab === s ? { background: "var(--accent)", color: "#fff" } : undefined} onClick={() => { useStore.setState({ audiusSrc: s }); searchAudius("", true, s === "all" ? "audius" : s); }}>
            {s === "all" ? "All sources" : s === "audius" ? "Audius" : s === "ia" ? "Archive.org" : s === "yt" ? "YouTube" : "Jamendo"}
          </button>
        ))}
        {srcTab !== "audius" && (
          <button
            className="genre-chip"
            aria-pressed={samples}
            style={samples ? { background: "var(--accent)", color: "#fff" } : undefined}
            title="Include short sounds and samples (under 30s)"
            onClick={() => {
              const v = !samples;
              useStore.setState({ audiusSamples: v });
              if (q) (srcTab === "all" ? searchAll(q, true, v ? 1 : 30) : searchAudius(q, true, srcTab, v ? 1 : 30));
            }}
          >
            Samples
          </button>
        )}
      </div>
      <div className="table">
        <div className="tr thead">
          <div className="th art" />
          <div className="th grow">Title</div>
          <div className="th grow">Artist</div>
          <div className="th genre">Genre</div>
          <div className="th num">Time</div>
          <div className="th lic">License</div>
          <div className="th actions" />
        </div>
        <div className="tbody">
          {!loading && shownFor && results.length === 0 && <div className="empty">No results</div>}
          {!shownFor && !loading && (srcTab === "audius" || srcTab === "all") && (
            <div className="empty">
              <div className="genre-chips">
                {TRENDING.map(([label, q]) => (
                  <button key={q} className="genre-chip trend" onClick={() => doSearch(q, true)}>
                    <Icon name="zap" size={11} />
                    {label}
                  </button>
                ))}
              </div>
              <div className="genre-chips">
                {GENRES.map((g) => (
                  <button key={g} className="genre-chip" onClick={() => doSearch(g, true)}>
                    {g}
                  </button>
                ))}
              </div>
            </div>
          )}
          {!shownFor && !loading && (srcTab === "ia" || srcTab === "jam" || srcTab === "yt") && (
            <div className="empty">{srcTab === "ia" ? "Search free netlabel releases and open collections on the Internet Archive." : srcTab === "yt" ? "Search YouTube — audio is extracted locally with yt-dlp." : "Search Jamendo — needs JAMENDO_CLIENT_ID in Waddle's environment."}</div>
          )}
          {results.map((t) => {
            const lib = inLib.get(t.id);
            const ready = lib?.status === "ok";
            const busy = adding[t.id] || (lib && lib.status !== "ok" && lib.status !== "error");
            return (
              <div
                key={t.id}
                className={`tr arow ${busy ? "pending" : ""}`}
                data-audius-row={t.id}
                onPointerDown={(e) => beginDrag(e, { kind: "audius", track: t, label: t.title })}
                title={`${t.title} — ${t.artist}\n${t.url}${t.mood ? `\nMood: ${t.mood}` : ""}`}
              >
                <div className="td art">{t.artwork ? <img src={t.artwork} alt="" draggable={false} /> : <Icon name="note" size={14} />}</div>
                <div className="td grow">
                  <Hl text={t.title} words={hlWords} />
                  {ready && (
                    <span className="in-lib">
                      <Icon name="check" size={11} /> in library
                    </span>
                  )}
                </div>
                <div className="td grow dim2">
                  <Hl text={t.artist} words={hlWords} /> <span className="dim">@{t.handle}</span>
                </div>
                <div className="td genre dim2">{t.genre}</div>
                <div className="td num">{fmtTime(t.duration)}</div>
                <div className="td lic dim">{t.license ?? "All rights reserved"}</div>
                <div className="td actions show">
                  {busy ? (
                    <span className="adding">
                      <span className="spinner" /> streaming…
                    </span>
                  ) : (
                    <>
                      <button className="mini a" title="Send to deck 1" onClick={(e) => (e.stopPropagation(), toDeck(0, t))}>
                        1
                      </button>
                      <button className="mini b" title="Send to deck 2" onClick={(e) => (e.stopPropagation(), toDeck(1, t))}>
                        2
                      </button>
                      <button className="mini seg" title="Pick a segment" onClick={(e) => (e.stopPropagation(), segment(t))}>
                        <Icon name="scissors" size={12} />
                      </button>
                      {!ready && (
                        <button className="mini" data-ai="audius-add" title="Add to your library" onClick={(e) => (e.stopPropagation(), addAudius(t))}>
                          + Add
                        </button>
                      )}
                    </>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
