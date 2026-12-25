import { api, AudiusTrack, StreamSource, toast, useStore } from "./api";

type Source = StreamSource;
const srcOf = (t: AudiusTrack): Source => (t.id.startsWith("ia:") ? "ia" : t.id.startsWith("jam:") ? "jam" : t.id.startsWith("yt:") ? "yt" : "audius");
const srcLabel = (s: Source) => (s === "ia" ? "the Internet Archive" : s === "jam" ? "Jamendo" : s === "yt" ? "YouTube" : "Audius");

/** Library id of a streamed track, adding (streaming + analyzing) it first if needed. */
export async function ensureAudius(t: AudiusTrack): Promise<number> {
  const src = srcOf(t);
  const libPath = src === "ia" ? `ia://${t.id.slice(3)}` : src === "jam" ? `jam://${t.id.slice(4)}` : src === "yt" ? `yt://${t.id.slice(3)}` : `audius://${t.id}`;
  const existing = useStore.getState().tracks.find((x) => x.path === libPath);
  if (existing && existing.status === "ok") return existing.id;
  useStore.setState((s) => ({ audiusAdding: { ...s.audiusAdding, [t.id]: true } }));
  try {
    return await (src === "ia" ? api.iaAdd(t) : src === "jam" ? api.jamAdd(t) : src === "yt" ? api.ytAdd(t) : api.audiusAdd(t));
  } finally {
    useStore.setState((s) => {
      const a = { ...s.audiusAdding };
      delete a[t.id];
      return { audiusAdding: a };
    });
  }
}

export async function addAudius(t: AudiusTrack) {
  try {
    await ensureAudius(t);
    toast(`Added ${t.title} by ${t.artist} from ${srcLabel(srcOf(t))}`);
  } catch (e) {
    toast(String(e));
  }
}

let timer: number | undefined;
let seq = 0;
/** Search a free source (debounced); results land in the store. */
export function searchAudius(q: string, immediate = false, source: Source = "audius", minSeconds = 30) {
  useStore.setState({ audiusQuery: q });
  clearTimeout(timer);
  const run = async () => {
    const query = q.trim();
    // clearing also drops any search still in flight
    if (!query) {
      seq++;
      return useStore.setState({ audiusResults: [], audiusFor: "", audiusLoading: false });
    }
    const my = ++seq;
    useStore.setState({ audiusLoading: true });
    try {
      const res = await (source === "ia" ? api.iaSearch(query, minSeconds) : source === "jam" ? api.jamSearch(query, minSeconds) : source === "yt" ? api.ytSearch(query, minSeconds) : api.audiusSearch(query));
      if (my === seq) useStore.setState({ audiusResults: res, audiusFor: query, audiusLoading: false });
    } catch (e) {
      if (my === seq) useStore.setState({ audiusLoading: false, audiusFor: query });
      toast(String(e));
    }
  };
  if (immediate) run();
  else timer = window.setTimeout(run, 380);
}

/** Search every free source at once; results stream in as each source answers. */
export function searchAll(q: string, immediate = false, minSeconds = 30) {
  useStore.setState({ audiusQuery: q });
  clearTimeout(timer);
  const run = async () => {
    const query = q.trim();
    if (!query) {
      seq++;
      return useStore.setState({ audiusResults: [], audiusFor: "", audiusLoading: false });
    }
    const my = ++seq;
    useStore.setState({ audiusLoading: true, audiusResults: [], audiusFor: query });
    let settled = 0;
    const failures: string[] = [];
    const noteSettled = () => {
      if (my !== seq) return;
      useStore.setState({ audiusLoading: settled < 4 });
      if (settled === 4 && failures.length) {
        const any = useStore.getState().audiusResults.length > 0;
        toast(any ? `${failures.join(", ")} unavailable right now` : `Search failed on ${failures.join(", ")}`);
      }
    };
    const merge = (res: AudiusTrack[]) => {
      settled++;
      if (my !== seq) return;
      useStore.setState((s) => {
        const seen = new Set(s.audiusResults.map((t) => t.id));
        return { audiusResults: [...s.audiusResults, ...res.filter((t) => !seen.has(t.id))] };
      });
      noteSettled();
    };
    const fail = (name: string) => () => {
      settled++;
      failures.push(name);
      noteSettled();
    };
    void api.audiusSearch(query).then(merge, fail("Audius"));
    void api.iaSearch(query, minSeconds).then(merge, fail("Archive.org"));
    void api.jamSearch(query, minSeconds).then(merge, fail("Jamendo"));
    void api.ytSearch(query, minSeconds).then(merge, fail("YouTube"));
  };
  if (immediate) run();
  else timer = window.setTimeout(run, 380);
}
