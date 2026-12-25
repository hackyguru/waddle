# Phase 0 — Waddle on Windows: findings

Date: 2026-12-25. Fork: `github.com/Aadithkl/waddle` (origin). Clone: `C:\Users\Aadith\waddle`.
Upstream remote `upstream` = `github.com/hackyguru/waddle`. Branch `main`, clean except this file
and `graphify-out/` (both untracked; nothing committed).

## Graphify

Run: `python -m graphify update .` (AST only, 0 tokens). Output in `graphify-out/`:
`graph.json`, `graph.html`, `GRAPH_REPORT.md`. As of the final Phase 1 + sources pass:
**1,269 nodes · 3,542 edges · 42 communities** (`graphify-out/` is gitignored — decided in
Phase 1; re-run `python -m graphify update .` after code changes to refresh).
God nodes at first build: `Core` (101 edges), `call_tool()` (66), `Library` (38), `Radio` (26).

## Machine inventory (verified)

| Tool | State |
|---|---|
| Node v25.6.0 | present |
| pnpm | **missing** (corepack present via hermes node — enables pnpm) |
| Rust / cargo / rustup | **missing** (no `~/.cargo`) |
| MSVC `cl`/`link`, `vswhere`, VS | **missing** |
| WebView2 (HKLM) | present |
| opencode v2.6.7 | present (`Roaming\npm\opencode.cmd`), headless smoke OK ($0) |
| claude, codex | present (npm shims) |
| uv | present (hermes bin + `~/.local/bin`) |
| ffmpeg 9.0.2 (Gyan full build) | present (WinGet) |

Versions as observed 2026-12-25; upstream asset hashes and OpenCode behaviour below were
observed the same day and are not reproducible offline.

## Build attempt: NOT RUN — toolchain missing first

`cargo check` cannot run until Phase 1 installs: (1) Visual Studio Build Tools 2022 with
"C++ build tools" (MSVC v143 + Windows SDK) — also required by `rusqlite` bundled SQLite build
script; (2) rustup with the MSVC host toolchain; (3) pnpm via corepack. Then enumerate real
compile errors. Predicted errors below come from a verified static audit (grep + reads).

## Windows blockers (fix in Phase 1)

### Compile errors at HEAD — only these two

1. `radio.rs:10` — unconditional `use std::os::unix::process::CommandExt;` → compile error on
   Windows. Only use is `.process_group(0)` at line 385.
2. `stream.rs:10-11` — unconditional `std::os::unix` imports (`OpenOptionsExt`, `CommandExt`),
   used at line 186 (`.mode(0o755)`), line 229 (`.mode(0o600)` on the `platforms.json` secret
   file), line 456 (`pre_exec` + `dup2` onto fd 3 — the video-on-fd-0/sound-on-fd-3 trick,
   POSIX-only), and the `#[cfg(test)]` `PermissionsExt` import at line 684.

Everything below compiles on Windows and fails at runtime instead — `cargo check` surfaces
items 1-2 in rustc (item 8 may also surface via `build.rs`/`tauri_build`, which parses
`tauri.conf.json`), so Phase 1 must test these paths, not just compile.

### Runtime / behavioral blockers

3. `agent.rs:21` — `SHELL` fallback `/bin/zsh`; lines 46-52 `HOME`-based unix claude candidate
   paths (`{home}/.claude/local/claude`, `~/.local/bin/claude`, …); line 409
   `Command::new("kill")` → Windows: `taskkill /PID <pid> /T /F` (tree kill; the npm `.cmd`
   shim spawns a node child, so tree kill matters).
4. `stems.rs:382` `/usr/bin/nice`; lines 430-436 `find_uv()` hard-coded unix uv dirs plus PATH
   `split(':')` (needs `;` split + `uv.exe` suffix — this machine has `C:\Users\Aadith\.local\bin\uv.exe`,
   so the PATH fix suffices here); line 455 `env/bin/python` → Windows venv is
   `Scripts\python.exe`; lines 464-466 `/usr/bin/python3` fallback; line 388
   `PYTORCH_ENABLE_MPS_FALLBACK=1` harmless but gate it.
5. `core.rs:2787-2799` `recording_path()` requires env `HOME` (Windows default has
   `USERPROFILE`, so recording/video export fails before `viz::render` is reached) and shells
   out to `date` for the filename stamp. Fix: `USERPROFILE`/known-folder `Music` + format the
   stamp in Rust. Same `HOME` habit at `mcp.rs:916` (`~/` expansion) and `agent.rs:46-48`.
6. `lib.rs:310` and `lib.rs:647` — `Command::new("open").arg("-R")` (macOS Finder reveal) →
   Windows: `explorer /select,`.
7. `radio.rs:284` `/usr/bin/tar -xzf` extraction and `radio.rs:382` `/bin/sh` cleanup script
   (replacements in the radio design below); `stream.rs:187` `/usr/bin/gunzip` (see stream notes).
8. `tauri.conf.json:21-26` — `titleBarStyle: Overlay`, `hiddenTitle: true`, and
   `trafficLightPosition` are macOS fields (verify Tauri tolerates them on Windows at build
   time). Icons already include `icon.ico`.
9. `build.rs` compiles `viz.m` only on macOS (guarded, fine) — but bundled SQLite still needs `cl.exe`.

All core deps are cross-platform (cpal/WASAPI, midir, symphonia, rusqlite). Tauri
`app_data_dir()` paths are Windows-correct; hand-built `HOME` paths (item 5) are not.

## lyrics.rs — Windows port design (verified sources)

- Gate to remove: `lyrics.rs:208` bails unless macOS aarch64. Spawn at line 221 uses
  `/usr/bin/nice -n 10`. `PACKAGES` (line 22) is `["mlx-whisper==0.4.3", "scipy"]` unconditional.
- Worker protocol stays identical (JSON lines: job `{id, vocals, out}`, events `ready/done/error`);
  only the transcription engine changes: MLX is Apple-silicon-only.
- Windows engine: **faster-whisper** (CTranslate2, has win_amd64 wheels). In `lyrics_worker.py`
  branch: `try: import mlx_whisper / except ImportError: from faster_whisper import WhisperModel`.
  faster-whisper path: `WhisperModel("large-v3-turbo", device="cpu", compute_type="int8")`,
  `transcribe(x16, language="en", word_timestamps=True, condition_on_previous_text=False)`;
  convert returned segment/word objects to the same plain dicts the code already consumes.
  Both the import (line 22) and the warm-up transcribe (line 24) must branch, and
  `DJP_WHISPER_MODEL` (line 12) defaults to the MLX HF repo id — the faster-whisper branch
  needs its own default (e.g. `large-v3-turbo`) while keeping the env override working.
  Everything downstream (hallucination filter, loudness gate, `lines_of`) is unchanged.
- Rust changes: `PACKAGES` per-platform (Windows: `faster-whisper`, `scipy`, `soundfile`, `numpy<2`
  — the `<2` matters: the shared stems env pins it, an unpinned install would break Demucs);
  bump `ENV_VERSION` on any `PACKAGES` change so the marker check forces a one-time reinstall.
  Workers spawn with `-X utf8` (before `-I`): Windows pipes otherwise decode the JSON job
  lines as cp1252. `graphify-out/` is gitignored. Phase 1 also added an OpenCode AI driver
  (`ai.provider` = "claude" | "opencode", generated project config with MCP + a permission
  deny block, provider-aware availability gates everywhere).
  env-check import string (line 271) per platform; spawn `py` directly on Windows (`nice` only
  under `cfg(unix)`); allow gate for `target_os="windows"` x86_64. Depends on the `stems.rs`
  `Scripts\python.exe` fix. Model download ~1.6 GB into the existing HF cache dir (unchanged).
  CPU int8 will be slower than the Mac GPU (tens of seconds/song) — acceptable for v1; CUDA later.

## radio.rs — Windows port design (verified upstream)

- **Good news:** `logos-logoscore-cli` 0.4.0 ships `logosctl-x86_64-windows.zip`
  (114,185,352 bytes, sha256 `f653cb356483fd57c65d1e1d7de622d6866587088efeb14d0dbc28c60d29fbe5`).
- **Blocker:** the Booth `.lgx` modules have **no Windows variants**. Inspected
  `libp2p_module-1.1.2.lgx`: a tar.gz with `variants/darwin-arm64`, `variants/linux-amd64`,
  `variants/linux-arm64` only (same file Waddle downloads on Mac, sha verified). So the Logos
  station stack cannot run natively on Windows until upstream ships windows module variants.
- Code port (do it anyway, feature-detect at setup): `AVAILABLE` (line 26) =
  macos-aarch64 **or** windows-x86_64; per-platform `RUNTIME`/asset (windows zip + sha above;
  extraction via Windows `tar -xf` — bsdtar handles zip, drop the `-z`); `ctl()` (line 214)
  → `bin\logosctl.exe`; `command()` (line 312) already sets `LOGOSCTL_CONFIG_DIR` +
  `CFFIXED_USER_HOME` (verify windows logosctl honours them; `HOME` set too, harmless);
  `stop_daemon_later` `/bin/sh -c` (line 382) → sequential direct `logosctl` calls in a thread
  with `CREATE_NEW_PROCESS_GROUP` (0x200) via windows `CommandExt::creation_flags`;
  ffmpeg path (line 554) → `ffmpeg.exe`. Setup must check module variants and fail with a clear
  "upstream has no Windows Logos modules yet" message instead of a half-install.
- Stretch option: WSL2 Ubuntu sidecar running linux-amd64 logosctl + modules
  (`linux-amd64` variants exist), Windows app drives it via `wsl.exe`. Decide in Phase 1.

## viz.rs — Windows port design (verified sources)

- Already cross-platform: `Capture`, `cues()`, `Job` (viz.rs 1-99) + tests. The real `render()`
  is macOS-only: lines 209-212 are a compiling non-macOS stub that returns an error. `Live` is
  `#[cfg(target_os = "macos")]` (lines 138-169) and only used by stream's `draw()` (597-599);
  stream's non-macOS `draw` is a no-op stub (622-623), so the absent `Live` does not break the
  Windows build. `core.rs:1409` calls `viz::render` unconditionally, so no call-site changes needed.
- `viz.m` (564 lines, macOS-only) draws: spectrum ring bars (FFT bands), glowing circle scope,
  feedback-trail canvas, title/artist/brand text (CoreText). Port as **pure Rust** (keeps the
  macOS FFI path untouched; same code later serves Windows `Live`):
  - Renderer into a BGRA buffer: FFT via existing `rustfft` dep → band ring; balance lerps deck
    colours; canvas fade for trails. Text via a small pure-Rust font crate (Phase 1 pick, e.g.
    fontdue) loading Segoe UI from `C:\Windows\Fonts\seguisb.ttf` (Arial fallback).
  - `render()`: decode the WAV (`decode.rs`) → walk frames at 30 fps → pipe raw BGRA frames to
    ffmpeg stdin → mux original WAV audio → mp4 (libx264/aac). `Job.progress` = frames done/total;
    poll `Job.cancel`.
  - ffmpeg source: reuse `stream.rs` download machinery with a Windows asset, or system ffmpeg
    (present here) for v1.

Adjacent `stream.rs` Windows notes: `/usr/bin/gunzip` (line 187) → in-Rust inflate or Windows tar;
`ENCODER` (lines 25-38) is arch-gated with **darwin URLs in both branches** — on Windows x86_64
the `not(aarch64)` branch would download `ffmpeg-darwin-x64.gz`, so it needs a `target_os`
guard plus a Windows ffmpeg asset (or PATH discovery); `status.available` (line 126) is
macOS-only and gates streaming; the `.mode(0o755/0o600)` calls (lines 186/229) and their test
(lines 684-691) are unix-only — `platforms.json` holds stream secrets, so Windows needs an
ACL-based equivalent, not just dropping the mode; the fd-3
two-input trick cannot work on Windows → audio-only streaming first, video+sound via a named
pipe (`\\.\pipe\...`) as a Phase 2 spike.

## OpenCode driver — Phase 0 verification

- Headless works: `opencode run --format json "Reply with exactly: OK"` → `OK`, $0, JSON events
  (`step_start/text/step_finish`). Flags: `--format json`, `--auto`, `--model provider/model#variant`,
  `--session`, `--agent`, `--standalone`.
- Remote-MCP schema proven by the user's own global config (`mcp.<name> = {type: remote, url, enabled}`).
- **Not proven:** injecting the Waddle MCP server into a spawned run without mutating global
  config. Project `opencode.json` (temp dir and git root), `OPENCODE_CONFIG_DIR`, and
  `OPENCODE_CONFIG` were all **not** reflected by `opencode mcp list` / `debug config`
  (may be a list-command/service limitation in v2.6.7). Phase 1 spike, in order:
  1. live dummy MCP server + `opencode run --standalone` in a git worktree with a project `opencode.json`;
  2. fallback: merge into global config via `opencode mcp add waddle --url http://127.0.0.1:7337/mcp`
     (consented, removable by editing the config);
  3. fallback: ACP mode (`opencode acp`) with per-session MCP servers.
- Claude Code driver needs the `agent.rs` fixes above (PATH/shim detection via `where.exe`,
  `.cmd` spawn, `taskkill /T`). Codex CLI also present as a third driver candidate.

## Licensing

The repo is AGPL-3.0-only (`LICENSE`; also declared in `package.json`/`Cargo.toml`), and
`NOTICE` requires keeping the "Based on Waddle by hackyguru" credit with the source link.
The Windows port must: ship `LICENSE`/`NOTICE` verbatim with any binary, publish the modified
sources (including all Windows patches) under AGPL-3.0 when distributing, mark what changed,
and not relicense. Credit upstream in the README/About screen. Third-party binaries bundled later (e.g. ffmpeg)
keep their own license terms — check them before bundling. A purely local, undistributed
build has no source-publication duty, but the fork is public on GitHub, so treat the patches
as publishable from day one.

## Phase 1 entry steps

1. Install VS Build Tools 2022 (C++ workload) + rustup (MSVC) + pnpm (corepack). Run
   `cargo check` on the untouched tree; record real errors against the predictions above.
2. Branch `feature/windows-port` on the fork (never commit port work to `main`).
3. Fix compile errors 1-2 and runtime/platform blockers 3-4 behind `cfg` branches so macOS
   still builds (item 5 before any recording/video test); get `pnpm tauri dev`
   opening on Windows, decks playing via WASAPI (no AI yet).
4. First verify the shared stems env has Windows wheels (`stems.rs:28`: `torch==2.15.0`,
   `torchaudio==2.11.1`, `demucs==4.0.1`, `numpy<2`) — lyrics depends on this env
   (`lyrics.rs:259`), so a missing win_amd64 wheel blocks both stems and lyrics.
   Then: lyrics (faster-whisper) → viz (pure-Rust renderer) → radio (code port + upstream-blocked
   message; WSL sidecar only if pursued) → stream audio-only.
5. AI drivers: Claude fix → OpenCode spike → OpenAI-compatible API loop.
