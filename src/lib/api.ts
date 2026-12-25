import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { create } from "zustand";
import { useLayout } from "./layout";

export type DeckStatus = {
  track_id: number | null;
  playing: boolean;
  pos: number;
  duration: number;
  rate: number;
  bpm: number;
  beat: number;
  ended: boolean;
  volume: number;
  eq_low: number;
  eq_mid: number;
  eq_high: number;
  filter: number;
  echo: number;
  level: number;
  cue: boolean;
  /** Deck-queue item playing now (0 = a plain load). */
  item: number;
  next_item: number | null;
  repeat: boolean;
  region: [number, number] | null;
  segment: boolean;
  xfading: boolean;
  starting: boolean;
  start_beat: number | null;
  /** Separated stems are loaded: the VOCALS / MUSIC toggles act instantly. */
  stems: boolean;
  /** [vocals, music] levels asked for (1 = on). */
  stem_mix: [number, number];
  /** Fades on every repeat of a loop, in beats (in, out). */
  loop_fade?: [number, number];
  next_stems?: boolean;
  /** manual loop [start, end] in seconds (kept after exit for RELOOP) */
  mloop?: [number, number] | null;
  mloop_on?: boolean;
  loop_in?: number | null;
  reverse?: boolean;
  censor?: boolean;
  slip?: boolean;
  /** where the song would be (slip / censor), seconds */
  slip_pos?: number | null;
  keylock?: boolean;
  /** KEY SHIFT, semitones */
  semis?: number;
  fx?: FxStatus;
  fx_pending?: boolean;
};

export type DeckQueueItem = {
  uid: number;
  track_id: number;
  start_bar: number | null;
  end_bar: number | null;
  label: string | null;
  fade_bars: number;
};

export type TransitionStatus = {
  id: number;
  state: "armed" | "running";
  from_deck: number;
  to_deck: number;
  style: string;
  trigger_beat: number;
  length_beats: number;
  progress: number;
};

export type EngineStatus = {
  decks: [DeckStatus, DeckStatus];
  crossfader: number;
  master: number;
  transition: TransitionStatus | null;
  last_done_transition: number;
  sample_rate: number;
  master_level: number;
  output: string;
  channels: number;
  buffer_size: number | null;
  master_out: [number, number];
  cue_out: [number, number] | null;
  cue_mix: number;
  limiter: boolean;
  audio_error: string | null;
  recording?: boolean;
  /** sampler slots: 0 empty, 1 loaded, 2 playing, 3 waiting for its beat */
  sampler?: number[];
  sampler_vol?: number;
  rec_dropped?: number;
};

export type AudioConfig = {
  device: string | null;
  sample_rate: number | null;
  buffer_size: number | null;
  master_out: [number, number] | null;
  cue_out: [number, number] | null;
};

export type MidiAction =
  | "play" | "cue" | "cue_start" | "sync" | "pfl" | "jog_touch" | "jog_scratch" | "jog_bend" | "jog_search" | "tempo"
  | "volume" | "eq_high" | "eq_mid" | "eq_low" | "filter" | "crossfader" | "headphone_mix" | "browse_turn" | "browse_press"
  | "load" | "hot_cue" | "hot_cue_clear";

export type MidiBinding = { status: number; data1: number; action: MidiAction; deck: number; lsb: number | null; index: number };

export type Settings = {
  audio: AudioConfig;
  mixing: {
    sync_range_pct: number;
    tempo_slider_pct: number;
    default_style: string;
    quantize: boolean;
    limiter: boolean;
    cue_mix: number;
    auto_stems: boolean;
    prepare_library: boolean;
  };
  controller: { enabled: boolean; port: string | null; preset: string; learned: MidiBinding[]; jog_sensitivity: number; auto_audio: boolean };
  library: { bpm_min: number; bpm_max: number };
  ai: {
    auto_extend: boolean;
    model: string | null;
    cursor: boolean;
    provider: string;
    claude_model: string | null;
    opencode_model: string | null;
    openai: { api_key: string; model: string; base_url: string };
    openai_compatible: { api_key: string; model: string; base_url: string };
  };
};

export type DeviceInfo = {
  name: string;
  is_default: boolean;
  max_channels: number;
  sample_rates: number[];
  buffer_min: number | null;
  buffer_max: number | null;
};

export type AudioInfo = { device: string; sample_rate: number; channels: number; buffer_size: number | null; latency_ms: number | null };

export type ControllerStatus = {
  inputs: string[];
  connected: string | null;
  preset: string;
  learning: { action: MidiAction | null; deck: number; index: number } | null;
  monitor: string[];
  error: string | null;
};

export type MemoryCue = { t: number; name: string; color: string | null };
export type TrackCues = { cue: number | null; hot: (number | null)[]; names?: (string | null)[]; colors?: (string | null)[]; memory?: MemoryCue[] };
export type GridOp = "shift" | "downbeat_here" | "beat_here" | "bpm" | "bpm_nudge" | "double" | "half" | "reset";

/** Cue points per track, shared by the pads and the waveforms. */
export const useCues = create<{ byId: Record<number, TrackCues> }>(() => ({ byId: {} }));
export async function loadCues(id: number): Promise<TrackCues> {
  const c = await api.getCues(id);
  useCues.setState((s) => ({ byId: { ...s.byId, [id]: c } }));
  return c;
}
export function rememberCues(id: number, c: TrackCues) {
  useCues.setState((s) => ({ byId: { ...s.byId, [id]: c } }));
}

export type ResolvedPlan = {
  style: string;
  mix_out_bar: number;
  mix_in_bar: number;
  length_bars: number;
  incoming_rate: number;
  tempo_synced: boolean;
  warnings: string[];
};

export type ArmedInfo = {
  id: number;
  from: number;
  to: number;
  from_deck: number;
  to_deck: number;
  source: string;
  notes: string;
  resolved: ResolvedPlan;
};

export type UiState = {
  engine: EngineStatus;
  autopilot: boolean;
  brief: string | null;
  queue: number[];
  history: number[];
  /** unix seconds each history entry started */
  history_at?: number[];
  armed: ArmedInfo | null;
  agent_running: boolean;
  agent_available: boolean;
  set_bpm: number | null;
  library_total: number;
  library_pending: number;
  mcp_url: string;
  deck_queues: [DeckQueueItem[], DeckQueueItem[]];
  deck_now: [DeckQueueItem | null, DeckQueueItem | null];
  deck_stems: [DeckStems, DeckStems];
  /** recording the mix: [file, seconds so far] */
  recording?: [string, number] | null;
  /** the recording becomes a visualizer video when it stops */
  recording_video?: boolean;
  /** a video being rendered: progress 0..1 */
  video_render?: number | null;
  /** going live: on Logos radio, and on a streaming platform */
  radio?: RadioStatus;
  stream?: StreamStatus;
  /** the DJ is mixing this track in by hand; the autopilot follows */
  following?: string | null;
};

export type RadioStatus = {
  available: boolean;
  /** Setup can actually succeed here (not yet on Windows: no upstream Booth modules). */
  installable: boolean;
  phase: "none" | "setup" | "ready" | "starting" | "connecting" | "live" | "stopping";
  step: "sound" | "tor" | "join" | "announce";
  progress: number;
  /** bytes */
  download: number;
  name: string;
  public: boolean;
  fingerprint: string | null;
  secs: number;
  error: string | null;
};

export type Platform = "twitch" | "youtube" | "kick" | "mixcloud" | "icecast" | "custom";
export type StreamSource = "audius" | "ia" | "jam" | "yt";
export type StreamStatus = {
  available: boolean;
  /** Video streaming works (macOS only today; Windows is audio-only/Icecast). */
  video: boolean;
  phase: "none" | "setup" | "ready" | "connecting" | "live" | "reconnecting" | "stopping";
  progress: number;
  download: number;
  platform: Platform | null;
  secs: number;
  error: string | null;
  /** platforms with a remembered key: [server, station name] */
  saved: Partial<Record<Platform, [string, string]>>;
};

export type Track = {
  id: number;
  path: string;
  title: string;
  artist: string;
  album: string;
  genre: string;
  comment: string;
  duration: number;
  bpm: number | null;
  key: string | null;
  camelot: string | null;
  energy: number | null;
  status: string;
  rating?: number;
  /** times it started playing in a set, ever */
  plays?: number;
  /** unix seconds */
  last_played?: number | null;
  /** when it joined the library (unix seconds; unknown for older songs) */
  added?: number | null;
};

export type SmartRules = {
  text?: string;
  genre?: string;
  artist?: string;
  bpm_min?: number | null;
  bpm_max?: number | null;
  energy_min?: number | null;
  energy_max?: number | null;
  keys?: string[];
  compatible_with?: string | null;
  rating_min?: number | null;
  never_played?: boolean;
  added_days?: number | null;
  limit?: number | null;
};
export type Playlist = { id: number; name: string; smart: SmartRules | null; tracks: number[] };

export const usePlaylists = create<{ list: Playlist[] }>(() => ({ list: [] }));
export async function refreshPlaylists() {
  usePlaylists.setState({ list: await api.getPlaylists() });
}

/** Camelot keys that mix: same number, or ±1 in the same letter. */
export function camelotCompatible(a: string | null | undefined, b: string | null | undefined): boolean {
  const p = (c: string) => {
    const m = /^(\d+)([AB])$/i.exec(c.trim());
    return m ? { n: Number(m[1]), l: m[2].toUpperCase() } : null;
  };
  if (!a || !b) return false;
  const x = p(a);
  const y = p(b);
  if (!x || !y) return false;
  const d = Math.min((x.n - y.n + 12) % 12, (y.n - x.n + 12) % 12);
  return x.n === y.n || (x.l === y.l && d <= 1);
}

/** Within ±pct of a tempo, folding half / double time. */
/** A Camelot key moved by semitones (one semitone = 7 steps round the wheel). */
export function shiftCamelot(c: string, semis: number): string {
  const m = /^(\d{1,2})([AB])$/i.exec(c.trim());
  if (!m || !semis) return c;
  const n = ((((Number(m[1]) - 1 + 7 * semis) % 12) + 12) % 12) + 1;
  return `${n}${m[2].toUpperCase()}`;
}

export function bpmClose(a: number | null | undefined, ref: number, pct = 6): boolean {
  if (!a || !ref) return false;
  return [a, a * 2, a / 2].some((b) => Math.abs(b / ref - 1) * 100 <= pct);
}

export type DeckStems = {
  state: "na" | "idle" | "queued" | "working" | "ready" | "error";
  progress: number;
  eta: number;
  error: string | null;
};

export type AudiusTrack = {
  id: string;
  title: string;
  artist: string;
  handle: string;
  genre: string;
  mood: string;
  duration: number;
  bpm: number | null;
  key: string | null;
  license: string | null;
  artwork: string | null;
  url: string;
  plays: number;
  track_id: number | null;
};


/** Display name for streamed-source library rows (audius://, ia://, jam://, yt:// paths), else null. */
export const streamSrc = (t: { path: string } | undefined | null): string | null =>
  !t ? null : t.path.startsWith("audius://") ? "Audius" : t.path.startsWith("ia://") ? "Archive.org" : t.path.startsWith("yt://") ? "YouTube" : t.path.startsWith("jam://") ? "Jamendo" : null;
/** "vocals" / "instrumental" for stem tracks, else null. */
export const stemPart = (t: { path: string } | undefined | null) =>
  t?.path.startsWith("stem://") ? (t.path.split("/")[3]?.split("?")[0] as "vocals" | "instrumental") : null;

/** The original song a stem track was separated from (stem://<id>/<part>…), else the track itself. */
export const songIdOf = (t: { id: number; path: string }) => (t.path.startsWith("stem://") ? Number(t.path.slice(7).split("/")[0]) || t.id : t.id);

export type LyricLine = { text: string; s: number; e: number; w0: number; w1: number };
export type LyricsView = {
  state: "none" | "working" | "ready" | "error";
  error: string | null;
  language: string | null;
  lines: LyricLine[];
  words: [string, number, number][];
};
export type SamplerSlot = { name: string; source: { kind: string }; gain: number; looped: boolean; sync: boolean };

export type FxKind = "echo" | "delay" | "ping_pong" | "spiral" | "reverb" | "flanger" | "phaser" | "trans" | "roll";
export type FxStatus = { kind: FxKind; beats: number; level: number; on: boolean; off_in: number | null };

export type PerfAction =
  | "auto_loop" | "loop_in" | "loop_out" | "reloop" | "loop_halve" | "loop_double" | "loop_move" | "beat_jump"
  | "reverse" | "censor" | "slip" | "key_lock" | "key_up" | "key_down" | "key_reset" | "key_shift" | "tempo" | "tempo_range";

export type LyricHit = { occurrence: number; start_sec: number; end_sec: number; words: string; line: string; start_bar: number; end_bar: number };

export type LogEntry = { ts: number; kind: string; text: string };

export type Section = { kind: string; start_bar: number; end_bar: number };

export type Analysis = {
  bpm: number;
  first_beat: number;
  duration: number;
  key: string;
  camelot: string;
  bars: number;
  bar_energy: number[];
  bar_bass: number[];
  sections: Section[];
  mix_in_bar: number;
  mix_out_bar: number;
  energy: number;
  /** the analyzed grid [bpm, first_beat], once it's been edited by hand */
  grid_orig?: [number, number] | null;
};

export type Waveform = { fps: number; low: Uint8Array; mid: Uint8Array; high: Uint8Array };

export type Param = "volume" | "eq_low" | "eq_mid" | "eq_high" | "filter" | "echo";

export const api = {
  getState: () => invoke<UiState>("get_state"),
  getLog: () => invoke<LogEntry[]>("get_log"),
  getLibrary: () => invoke<Track[]>("get_library"),
  getFolders: () => invoke<string[]>("get_folders"),
  importPaths: (paths: string[]) => invoke<number>("import_paths", { paths }),
  removeTracks: (trackIds: number[]) => invoke<number>("remove_tracks", { trackIds }),
  getArtwork: (trackId: number) => invoke<string | null>("get_artwork", { trackId }),
  getAnalysis: (trackId: number) => invoke<Analysis | null>("get_analysis", { trackId }),
  /** Returns a message when the load became a "play next" during a set. */
  loadDeck: (deck: number, trackId: number) => invoke<string | null>("load_deck", { deck, trackId }),
  playNext: (trackId: number, soon: boolean) => invoke<string>("play_next", { trackId, soon }),
  play: (deck: number) => invoke<void>("deck_play", { deck }),
  pause: (deck: number) => invoke<void>("deck_pause", { deck }),
  seek: (deck: number, sec: number) => invoke<void>("deck_seek", { deck, sec }),
  setParam: (deck: number, param: Param, value: number) => invoke<void>("set_param", { deck, param, value }),
  setCrossfader: (value: number) => invoke<void>("set_crossfader", { value }),
  queueSet: (trackIds: number[]) => invoke<number[]>("queue_set", { trackIds }),
  revealTrack: (id: number) => invoke<void>("reveal_track", { id }),
  importM3u: (path: string) => invoke<[number, number, number]>("import_m3u", { path }),
  exportM3u: (ids: number[], path: string) => invoke<[number, number]>("export_m3u", { ids, path }),
  queueAdd: (trackIds: number[]) => invoke<number[]>("queue_add", { trackIds }),
  startSet: () => invoke<string>("start_set"),
  stopSet: () => invoke<void>("stop_set"),
  skip: () => invoke<string>("skip"),
  aiBrief: (brief: string) => invoke<void>("ai_brief", { brief }),
  aiStop: () => invoke<void>("ai_stop"),
  setTrackInfo: (trackId: number, title: string, artist: string, genre: string) => invoke<void>("set_track_info", { trackId, title, artist, genre }),
  setRatings: (trackIds: number[], stars: number) => invoke<void>("set_ratings", { trackIds, stars }),
  setTrackBpm: (trackId: number, bpm: number) => invoke<void>("set_track_bpm", { trackId, bpm }),
  connectionInfo: () =>
    invoke<{ mcp_url: string; claude_path: string | null; command: string; ai_provider: string; opencode_command: string; opencode_path: string | null; openai_configured: boolean; openai_compatible_configured: boolean }>("connection_info"),
  redetectClaude: () => invoke<boolean>("redetect_claude"),
  opencodeModels: () => invoke<string[]>("opencode_models"),
  aiFetchModels: (baseUrl: string, apiKey: string) => invoke<string[]>("ai_fetch_models", { baseUrl, apiKey }),
  undoAudioSwitch: () => invoke<void>("undo_audio_switch"),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<AudioInfo | null>("save_settings", { settings }),
  listAudioDevices: () => invoke<DeviceInfo[]>("list_audio_devices"),
  reanalyzeAll: () => invoke<number>("reanalyze_all"),
  trackProblem: (id: number) => invoke<string | null>("track_problem", { id }),
  retryTrack: (id: number) => invoke<void>("retry_track", { id }),
  playlistsOrder: (ids: number[]) => invoke<void>("playlists_order", { ids }),
  controllerStatus: () => invoke<ControllerStatus>("controller_status"),
  controllerReconnect: () => invoke<void>("controller_reconnect"),
  midiLearn: (action: MidiAction, deck: number, index = 0) => invoke<void>("midi_learn", { action, deck, index }),
  midiCancelLearn: () => invoke<void>("midi_cancel_learn"),
  midiClearLearned: (index: number | null) => invoke<void>("midi_clear_learned", { index }),
  deckCue: (deck: number, down: boolean) => invoke<void>("deck_cue", { deck, down }),
  deckSync: (deck: number) => invoke<void>("deck_sync", { deck }),
  togglePfl: (deck: number) => invoke<void>("toggle_pfl", { deck }),
  setCueMix: (value: number) => invoke<void>("set_cue_mix", { value }),
  hotCue: (deck: number, index: number, clear: boolean) => invoke<void>("hot_cue", { deck, index, clear }),
  getPlaylists: () => invoke<Playlist[]>("get_playlists"),
  historyClear: () => invoke<void>("history_clear"),
  playlistCreate: (name: string, o: { smart?: SmartRules; tracks?: number[] } = {}) =>
    invoke<number>("playlist_create", { name, smart: o.smart ?? null, tracks: o.tracks ?? null }),
  playlistUpdate: (id: number, o: { name?: string; smart?: SmartRules; tracks?: number[] }) =>
    invoke<void>("playlist_update", { id, name: o.name ?? null, smart: o.smart ?? null, tracks: o.tracks ?? null }),
  playlistDelete: (id: number) => invoke<void>("playlist_delete", { id }),
  setRating: (trackId: number, stars: number) => invoke<void>("set_rating", { trackId, stars }),
  getCues: (trackId: number) => invoke<TrackCues>("get_cues", { trackId }),
  hotCueMeta: (trackId: number, index: number, name?: string, color?: string) =>
    invoke<TrackCues>("hot_cue_meta", { trackId, index, name: name ?? null, color: color ?? null }),
  memoryCue: (deck: number, op: "add" | "delete" | "rename" | "jump" | "prev" | "next", index?: number, name?: string) =>
    invoke<TrackCues>("memory_cue", { deck, op, index: index ?? null, name: name ?? null }),
  gridEdit: (deck: number, op: GridOp, value?: number) => invoke<Analysis>("grid_edit", { deck, op, value: value ?? null }),
  deckQueueAdd: (
    deck: number,
    trackId: number,
    o: { startBar?: number | null; endBar?: number | null; label?: string | null; fadeBars?: number | null; at?: number | null; now?: boolean } = {},
  ) =>
    invoke<string>("deck_queue_add", {
      deck,
      trackId,
      now: o.now ?? false,
      startBar: o.startBar ?? null,
      endBar: o.endBar ?? null,
      label: o.label ?? null,
      fadeBars: o.fadeBars ?? null,
      at: o.at ?? null,
    }),
  deckQueueRemove: (deck: number, uid: number) => invoke<void>("deck_queue_remove", { deck, uid }),
  deckQueueMove: (deck: number, uid: number, to: number) => invoke<void>("deck_queue_move", { deck, uid, to }),
  deckQueueClear: (deck: number) => invoke<void>("deck_queue_clear", { deck }),
  audiusSearch: (query: string) => invoke<AudiusTrack[]>("audius_search", { query }),
  audiusAdd: (track: AudiusTrack) => invoke<number>("audius_add", { track }),
  iaSearch: (query: string, minSeconds = 30) => invoke<AudiusTrack[]>("ia_search", { query, minSeconds }),
  iaAdd: (track: AudiusTrack) => invoke<number>("ia_add", { track }),
  jamSearch: (query: string, minSeconds = 30) => invoke<AudiusTrack[]>("jam_search", { query, minSeconds }),
  ytSearch: (query: string, minSeconds = 30) => invoke<AudiusTrack[]>("yt_search", { query, minSeconds }),
  ytAdd: (track: AudiusTrack) => invoke<number>("yt_add", { track }),
  jamAdd: (track: AudiusTrack) => invoke<number>("jam_add", { track }),
  aiCursorAlive: () => invoke<void>("ai_cursor_alive"),
  makeStems: (
    trackIds: number[],
    part: "vocals" | "instrumental",
    o: { targetBpm?: number; feel?: "auto" | "full" | "half"; semitones?: number; matchKeyOf?: number } = {},
  ) =>
    invoke<number[]>("make_stems", {
      trackIds,
      part,
      targetBpm: o.targetBpm ?? null,
      feel: o.feel ?? null,
      semitones: o.semitones ?? null,
      matchKeyOf: o.matchKeyOf ?? null,
    }),
  deckSkip: (deck: number) => invoke<string>("deck_skip", { deck }),
  setDeckStems: (deck: number, vocals: boolean, music: boolean) => invoke<string>("set_deck_stems", { deck, vocals, music }),
  setLoopRegion: (deck: number, startSec: number, endSec: number) => invoke<[number, number]>("set_loop_region", { deck, startSec, endSec }),
  mixTo: (deck: number, style: string, bars?: number) => invoke<string>("mix_to", { deck, style, bars }),
  setLoopFade: (deck: number, fadeIn: number, fadeOut: number) => invoke<string>("set_loop_fade", { deck, fadeIn, fadeOut }),
  exitLoop: (deck: number) => invoke<string>("exit_loop", { deck }),
  deckPerf: (deck: number, action: PerfAction, value?: number) => invoke<string>("deck_perf", { deck, action, value: value ?? null }),
  setFx: (deck: number, o: { kind?: FxKind; beats?: number; level?: number; on?: boolean; forBeats?: number }) =>
    invoke<string>("set_fx", { deck, kind: o.kind ?? null, beats: o.beats ?? null, level: o.level ?? null, on: o.on ?? null, forBeats: o.forBeats ?? null }),
  samplerBank: () => invoke<(SamplerSlot | null)[]>("sampler_bank"),
  samplerPlay: (slot: number, stop = false) => invoke<void>("sampler_play", { slot, stop }),
  samplerAssign: (slot: number, o: { builtin?: string; file?: string; clear?: boolean }) =>
    invoke<string>("sampler_assign", { slot, builtin: o.builtin ?? null, file: o.file ?? null, clear: o.clear ?? null }),
  samplerGrab: (slot: number, deck: number, beats: number) => invoke<string>("sampler_grab", { slot, deck, beats }),
  samplerEdit: (slot: number, o: { gain?: number; looped?: boolean; sync?: boolean; name?: string }) =>
    invoke<void>("sampler_edit", { slot, gain: o.gain ?? null, looped: o.looped ?? null, sync: o.sync ?? null, name: o.name ?? null }),
  samplerVolume: (v: number) => invoke<void>("sampler_volume", { v }),
  record: (on: boolean) => invoke<string>("record", { on }),
  recordVideo: (on: boolean) => invoke<string>("record_video", { on }),
  radioSetup: () => invoke<void>("radio_setup"),
  radioStart: (name: string, password?: string) => invoke<void>("radio_start", { name, password: password ?? null }),
  radioStop: () => invoke<void>("radio_stop"),
  radioRemove: () => invoke<void>("radio_remove"),
  streamSetup: () => invoke<void>("stream_setup"),
  /** an empty key means the remembered one */
  streamStart: (platform: Platform, target: { server: string; key: string; name: string }) => invoke<void>("stream_start", { platform, target }),
  streamStop: () => invoke<void>("stream_stop"),
  streamForget: (platform: Platform) => invoke<void>("stream_forget", { platform }),
  cancelVideo: () => invoke<void>("cancel_video"),
  quickTransition: (style?: string, at?: { deck: number; bar: number }) =>
    invoke<string>("quick_transition", { style: style ?? null, deck: at?.deck ?? null, atBar: at?.bar ?? null }),
  cancelQuick: () => invoke<string>("cancel_quick"),
  aiNudge: (kind: "more_energy" | "less_energy" | "surprise") => invoke<string>("ai_nudge", { kind }),
  revealFile: (path: string) => invoke<void>("reveal_file", { path }),
  setManualRate: (deck: number, rate: number) => invoke<void>("set_manual_rate", { deck, rate }),
  getLyrics: (trackId: number, start = false) => invoke<LyricsView>("get_lyrics", { trackId, start }),
  findLyric: (trackId: number, phrase: string, bars?: number) => invoke<LyricHit[]>("find_lyric", { trackId, phrase, bars }),
  lyricLoop: (o: { deck: number; trackId: number; phrase?: string; startSec?: number; endSec?: number; occurrence?: number; bars?: number; vocalsOnly?: boolean }) =>
    invoke<string>("lyric_loop", o),
  eject: (deck: number) => invoke<void>("deck_eject", { deck }),
  setRepeat: (deck: number, on: boolean) => invoke<void>("set_repeat", { deck, on }),
};

/** "Drop 2" style names for a track's sections, in order. */
export function sectionLabels(sections: Section[]): string[] {
  const seen: Record<string, number> = {};
  const total: Record<string, number> = {};
  for (const s of sections) total[s.kind] = (total[s.kind] ?? 0) + 1;
  return sections.map((s) => {
    const n = (seen[s.kind] = (seen[s.kind] ?? 0) + 1);
    const name = s.kind[0].toUpperCase() + s.kind.slice(1);
    return total[s.kind] > 1 ? `${name} ${n}` : name;
  });
}

// ------------------------------------------------------------------ store

export type View = "collection" | "queue" | "history" | "audius" | `pl:${number}`;
/** The library view from last time (playlists come back as the collection: they may be gone). */
function savedView(): View {
  try {
    const v = localStorage.getItem("waddle.view");
    // (not Audius: its search box would take the keyboard from the deck shortcuts at launch)
    return v === "queue" || v === "history" ? v : "collection";
  } catch {
    return "collection";
  }
}

type Store = {
  ui: UiState | null;
  uiAt: number;
  tracks: Track[];
  byId: Map<number, Track>;
  log: LogEntry[];
  view: View;
  search: string;
  toast: string | null;
  showConnect: boolean;
  showPrefs: boolean;
  toastAction: { label: string; run: () => void } | null;
  audiusQuery: string;
  /** Query the shown results belong to. */
  audiusFor: string;
  audiusResults: AudiusTrack[];
  audiusLoading: boolean;
  /** Audius ids being streamed + analyzed right now. */
  audiusAdding: Record<string, boolean>;
  /** Active free-source tab (shared with the AI cursor's search gestures). */
  audiusSrc: StreamSource | "all";
  audiusSamples: boolean;
  /** Stem menu open for a track, at a screen position. */
  /** Track open in the segment picker. */
  segTrack: number | null;
  /** Editing an existing deck-queue item in the picker. */
  segEdit: { deck: number; item: DeckQueueItem } | null;
  /** A song to find and select in the library (e.g. clicked on a deck). */
  reveal: number | null;
  setShowPrefs: (b: boolean) => void;
  setView: (v: View) => void;
  setSearch: (s: string) => void;
  setToast: (t: string | null) => void;
  setShowConnect: (b: boolean) => void;
};

export const useStore = create<Store>((set) => ({
  ui: null,
  uiAt: 0,
  tracks: [],
  byId: new Map(),
  log: [],
  view: savedView(),
  search: "",
  toast: null,
  showConnect: false,
  showPrefs: false,
  toastAction: null,
  segTrack: null,
  segEdit: null,
  reveal: null,
  audiusQuery: "",
  audiusFor: "",
  audiusResults: [],
  audiusLoading: false,
  audiusAdding: {},
  audiusSrc: "all",
  audiusSamples: false,
  setShowPrefs: (showPrefs) => set({ showPrefs }),
  setView: (view) => set({ view }),
  setSearch: (search) => set({ search }),
  setToast: (toast) => set({ toast }),
  setShowConnect: (showConnect) => set({ showConnect }),
}));

export function toast(msg: string, action?: { label: string; run: () => void }, ms = 3500) {
  useStore.setState({ toast: msg, toastAction: action ?? null });
  setTimeout(() => {
    if (useStore.getState().toast === msg) useStore.setState({ toast: null, toastAction: null });
  }, ms);
}

export async function refreshLibrary() {
  const tracks = await api.getLibrary();
  const old = useStore.getState().byId;
  useStore.setState({ tracks, byId: new Map(tracks.map((t) => [t.id, t])) });
  // only forget analyses that may have changed (re-analyzed, new tempo, or not ready last time):
  // clearing everything made grids, BAR readouts and the grid editor flicker on every star rating
  for (const [id, a] of analysisCache) {
    const was = old.get(id);
    const now = tracks.find((t) => t.id === id);
    if (!a || !was || !now || was.bpm !== now.bpm || was.status !== now.status) analysisCache.delete(id);
  }
}

export const IMPORT_EXTENSIONS = ["mp3", "m4a", "mp4", "m4v", "aac", "flac", "wav", "aif", "aiff", "ogg", "alac"];

/** Import files and/or folders, with user feedback. */
/** Import files / folders (playlist files become playlists). Resolves to how many songs were new. */
export async function importMusic(paths: string[]): Promise<number> {
  // playlist files become playlists (their songs join the library too)
  const lists = paths.filter((p) => /\.m3u8?$/i.test(p));
  paths = paths.filter((p) => !/\.m3u8?$/i.test(p));
  for (const l of lists) {
    try {
      const [id, n, missing] = await api.importM3u(l);
      refreshLibrary();
      toast(`Imported a playlist of ${n} song${n === 1 ? "" : "s"}${missing ? ` · ${missing} not found` : ""}`, {
        label: "Open",
        run: () => useStore.getState().setView(`pl:${id}`),
      });
    } catch (e) {
      toast(String(e));
    }
  }
  if (!paths.length) return 0;
  toast(paths.length === 1 ? "Importing…" : `Importing ${paths.length} items…`);
  try {
    const n = await api.importPaths(paths);
    toast(n === 0 ? "Nothing new to import (unsupported or already in your library)" : `Added ${n} track${n === 1 ? "" : "s"} — analyzing now`);
    await refreshLibrary();
    return n;
  } catch (e) {
    toast(`Import failed: ${e}`);
    return 0;
  }
}

/** Save songs as an .m3u8 playlist file, asking where. */
export async function exportPlaylist(name: string, ids: number[]) {
  const path = await saveDialog({ title: "Export playlist", defaultPath: `${name.replace(/[\/:]/g, "-")}.m3u8`, filters: [{ name: "Playlist", extensions: ["m3u8", "m3u"] }] });
  if (!path) return;
  try {
    const [n, skipped] = await api.exportM3u(ids, path);
    toast(`Exported ${n} song${n === 1 ? "" : "s"}${skipped ? ` · ${skipped} streamed or separated left out` : ""}`);
  } catch (e) {
    toast(String(e));
  }
}

/** Pick music files to import. */
export async function importFilesDialog() {
  const picked = await openDialog({ multiple: true, title: "Import music", filters: [{ name: "Music, video & playlists", extensions: [...IMPORT_EXTENSIONS, "m3u", "m3u8"] }] });
  if (picked) importMusic(Array.isArray(picked) ? picked : [picked]);
}
/** Pick a folder of music to import. */
export async function importFolderDialog() {
  const dir = await openDialog({ directory: true, multiple: false, title: "Add a music folder" });
  if (typeof dir === "string") await importMusic([dir]);
}

let libTimer: number | undefined;
export async function initStore() {
  await listen<UiState>("dj://state", (e) => useStore.setState({ ui: e.payload, uiAt: performance.now() }));
  await listen<LogEntry>("dj://log", (e) => useStore.setState((s) => ({ log: [...s.log.slice(-400), e.payload] })));
  await listen<{ device: string; reason: string; undoable: boolean }>("audio://switched", (e) => {
    const p = e.payload;
    if (p.undoable)
      toast(`Audio switched to ${p.device} — ${p.reason}`, { label: "Undo", run: () => api.undoAudioSwitch() }, 8000);
    else toast(`${p.reason}: audio back on ${p.device}`);
  });
  let plTimer = 0;
  await listen("playlists://changed", () => {
    clearTimeout(plTimer);
    plTimer = window.setTimeout(() => refreshPlaylists().catch(() => {}), 120);
  });
  refreshPlaylists().catch(() => {});
  await listen("library://changed", () => {
    clearTimeout(libTimer);
    libTimer = window.setTimeout(refreshLibrary, 700);
  });
  useStore.setState({ log: await api.getLog(), ui: await api.getState(), uiAt: performance.now() });
  await refreshLibrary();
}

// ------------------------------------------------------------------ caches

const waveCache = new Map<number, Waveform | null>();
const wavePending = new Map<number, Promise<void>>();
const analysisCache = new Map<number, Analysis | null>();
const analysisPending = new Map<number, Promise<void>>();

export function getWaveform(id: number | null | undefined): Waveform | null {
  if (id == null) return null;
  if (waveCache.has(id)) return waveCache.get(id)!;
  if (!wavePending.has(id)) {
    wavePending.set(
      id,
      invoke<ArrayBuffer>("get_waveform", { trackId: id })
        .then((buf) => {
          const dv = new DataView(buf);
          const fps = dv.getUint32(0, true);
          const n = dv.getUint32(4, true);
          const bytes = new Uint8Array(buf, 8);
          waveCache.set(id, { fps, low: bytes.subarray(0, n), mid: bytes.subarray(n, 2 * n), high: bytes.subarray(2 * n, 3 * n) });
        })
        .catch(() => void waveCache.set(id, null))
        .finally(() => wavePending.delete(id)),
    );
  }
  return null;
}

/** A fresh analysis for a track (e.g. after a grid edit): used straight away. */
export function rememberAnalysis(id: number, a: Analysis) {
  analysisCache.set(id, a);
}

export function getAnalysis(id: number | null | undefined): Analysis | null {
  if (id == null) return null;
  if (analysisCache.has(id)) return analysisCache.get(id)!;
  if (!analysisPending.has(id)) {
    analysisPending.set(
      id,
      api
        .getAnalysis(id)
        .then((a) => {
          analysisCache.set(id, a);
        })
        .catch(() => void analysisCache.set(id, null))
        .finally(() => analysisPending.delete(id)),
    );
  }
  return null;
}

/** Extrapolated deck position (seconds) for smooth 60fps drawing between 30Hz state updates. */
export function livePos(deck: number): number {
  const { ui, uiAt } = useStore.getState();
  if (!ui) return 0;
  const d = ui.engine.decks[deck];
  if (!d.playing) return d.pos;
  const dt = Math.min(0.1, (performance.now() - uiAt) / 1000);
  return Math.min(d.duration, d.pos + dt * d.rate);
}

export function fmtTime(s: number, tenths = false): string {
  if (!isFinite(s) || s < 0) s = 0;
  const m = Math.floor(s / 60);
  const sec = s - m * 60;
  return tenths ? `${String(m).padStart(2, "0")}:${sec.toFixed(1).padStart(4, "0")}` : `${m}:${String(Math.floor(sec)).padStart(2, "0")}`;
}

export function trackName(t: Track | undefined | null): string {
  if (!t) return "";
  return t.artist ? `${t.artist} – ${t.title}` : t.title;
}

export const SECTION_COLORS: Record<string, string> = {
  intro: "#3f3f46",
  drop: "#f43f5e",
  breakdown: "#818cf8",
  outro: "#3f3f46",
};

const artCache = new Map<number, string | null>();
const artPending = new Map<number, Promise<void>>();
/** A track's cover art URL (embedded or from Audius), fetched once; re-renders when it arrives. */
export function useArtwork(id: number | null | undefined): string | null {
  const [, bump] = useState(0);
  useEffect(() => {
    if (id == null || artCache.has(id)) return;
    let live = true;
    if (!artPending.has(id))
      artPending.set(
        id,
        api
          .getArtwork(id)
          .then((u) => void artCache.set(id, u))
          .catch(() => {}) // not cached: the next mount asks again
          .finally(() => artPending.delete(id)),
      );
    artPending.get(id)!.then(() => live && bump((n) => n + 1));
    return () => {
      live = false;
    };
  }, [id]);
  return id == null ? null : (artCache.get(id) ?? null);
}

/** Find a song in the library: show the collection, select the song and scroll to it. */
export function revealSong(t: { id: number; path: string }) {
  useLayout.setState({ lib: true });
  useStore.setState({ view: "collection", search: "", reveal: songIdOf(t) });
}

/** How far apart two songs are for a mix: tempo gap (half / double time counts) plus a penalty for a clashing key. */
export function mixDistance(a: Track, b: Track): number {
  const bpm = a.bpm && b.bpm ? Math.min(...[b.bpm, b.bpm * 2, b.bpm / 2].map((x) => Math.abs(x / a.bpm! - 1) * 100)) : 4;
  const key = a.camelot && b.camelot ? (camelotCompatible(a.camelot, b.camelot) ? 0 : 6) : 3;
  return bpm + key;
}

/** Reorder songs so each one mixes easily into the next, starting from `from` (nearest neighbour). */
export function smoothOrder<T>(items: T[], track: (x: T) => Track | undefined, from?: Track): T[] {
  const left = [...items];
  const out: T[] = [];
  let cur = from;
  while (left.length) {
    let best = 0;
    if (cur) {
      let d = Infinity;
      left.forEach((x, i) => {
        const t = track(x);
        const v = t ? mixDistance(cur!, t) : 1e6;
        if (v < d) (d = v), (best = i);
      });
    }
    const [x] = left.splice(best, 1);
    out.push(x);
    cur = track(x) ?? cur;
  }
  return out;
}

/** Why going from a to b is a hard mix (a big tempo gap and / or clashing keys), or null when it's easy enough. */
export function hardMix(a: Track, b: Track): string | null {
  const gap = a.bpm && b.bpm ? Math.min(...[b.bpm, b.bpm * 2, b.bpm / 2].map((x) => Math.abs(x / a.bpm! - 1) * 100)) : 0;
  const clash = !!(a.camelot && b.camelot && !camelotCompatible(a.camelot, b.camelot));
  const why = [gap > 8 && `${Math.round(gap)}% tempo gap`, clash && `${a.camelot} → ${b.camelot} keys clash`].filter(Boolean);
  return gap > 8 || (clash && gap > 3) ? why.join(", ") : null;
}

/** "1 song" / "3 songs". */
export const nSongs = (n: number) => `${n} song${n === 1 ? "" : "s"}`;
