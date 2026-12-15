import { api, AudiusTrack, toast, useStore } from "./api";

/** Library id of an Audius track, adding (streaming + analyzing) it first if needed. */
export async function ensureAudius(t: AudiusTrack): Promise<number> {
  const existing = useStore.getState().tracks.find((x) => x.path === `audius://${t.id}`);
  if (existing && existing.status === "ok") return existing.id;
  useStore.setState((s) => ({ audiusAdding: { ...s.audiusAdding, [t.id]: true } }));
  try {
    return await api.audiusAdd(t);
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
    toast(`Added ${t.title} by ${t.artist} from Audius`);
  } catch (e) {
    toast(String(e));
  }
}

let timer: number | undefined;
let seq = 0;
/** Search Audius (debounced); results land in the store. */
export function searchAudius(q: string, immediate = false) {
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
      const res = await api.audiusSearch(query);
      if (my === seq) useStore.setState({ audiusResults: res, audiusFor: query, audiusLoading: false });
    } catch (e) {
      if (my === seq) useStore.setState({ audiusLoading: false, audiusFor: query });
      toast(String(e));
    }
  };
  if (immediate) run();
  else timer = window.setTimeout(run, 380);
}
