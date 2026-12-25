# Waddle launcher scripts

Persistent (kept out of `%TEMP%`, which gets cleaned) launchers for Waddle 1.1 on Windows.

- `start-waddle.ps1` — the real launcher. Adds yt-dlp / ffmpeg / opencode / cargo to PATH, reads
  `JAMENDO_CLIENT_ID` from the user environment (registry), logs tool availability to
  `%APPDATA%\app.djpenguin.desktop\launcher.log`, refuses to start a second copy when port 7337
  is already listening, and starts the release `djpenguin.exe`. Paths are derived from
  `$PSScriptRoot`; set `WADDLE_EXE` to point at a specific binary.
- `start-waddle.vbs` — hidden wrapper used by the **Waddle** desktop shortcut.
- `start-waddle-dev.vbs` / `start-waddle-dev-run.bat` — hidden dev-stack variant used by the
  **Waddle (Dev)** desktop shortcut (`pnpm tauri dev`).
- `start-waddle.ps1 -Dev` runs the dev variant.

The app itself hosts the MCP server (`http://127.0.0.1:7337/mcp`) and spawns OpenCode, yt-dlp and
ffmpeg on demand — there is no separate service to start.
