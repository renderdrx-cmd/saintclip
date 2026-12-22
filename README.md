# saintclip

Lightweight clipping software for Windows: a Medal-style layout for weak PCs.
A single EXE, no Electron, no webview, no login, no cloud, no server, no telemetry.
The only network connection is the update check and the installer download from GitHub Releases (no account, no upload, no other server).
Everything else stays local.

**Status:** v0.1.1. The UI follows the structure of the Medal app (sidebar, recorder panel, gallery, player, settings page) but keeps our monochrome palette. The code targets Windows and is cross-checked on Linux with `cargo-xwin` for `x86_64-pc-windows-msvc`. The Windows runtime (Direct2D UI, WGC, encoder, audio, tray, hotkeys, toast, player, thumbnails) must be tested on the target PC - see the checklist below.

## Look and theme

Monochrome, quiet, drawn with Direct2D/DirectWrite (no standard controls). The window follows the Windows theme automatically (light/dark, no toggle). Font: Segoe UI.

- **Dark:** background `#0e0e0e`, text `#e9e9e9`, secondary `#8a8a8a`, dimmed `#6f6f6f`, lines/surfaces `#2c2c2c`.
- **Light:** background `#f4f4f2`, text `#141414`, secondary `#5f5f5f`, lines/surfaces `#dcdcda`.
- The title bar is tinted via DWM. No shadows, gradients, colored badges or colored icons; accent surfaces use the text color.

## Window

- Standard window: maximize button in the title bar, double-click on the title bar maximizes, resizable from every edge.
- **F11** toggles fullscreen; **Esc** leaves fullscreen.
- Minimum client size is 1080 x 640 logical pixels; the layout is clean at 1280 x 720, 1920 x 1080 and maximized, including the player.
- Closing the window hides it to the tray. Quit from the tray menu.

## Main window

### Sidebar (left)

- **Library** and **Favorites**.
- Bottom: gear (opens the settings page), storage display (space used by clips plus free drive space), app version (`v0.1`).
- Shift+click on the logo or a click on `v0.1` opens the settings page in the **Advanced** section.

### Recorder panel (top)

- Status: `Recording`, `Paused`, `Waiting for game`, or `Recording · <game name>` for the detected game.
- Small microphone level bar.
- Quick buttons: **Clip**, **Long**, **Shot** (with their hotkeys).
- Large main **Save clip** button (hotkeys `F9`, clip length and current clip length).
- **Set up PC** button at the top right (detects CPU cores, RAM, GPU/VRAM and hardware encoders and picks resolution, FPS, quality, encoder, bitrate and buffer size; clip length, folder, audio, hotkeys, monitor and toast stay unchanged).
- Message line for the last save, errors and hints.

### Library (gallery)

- Sidebar section **Albums** below the navigation: **All clips** (the normal library, not deletable), every named album with its clip count, and **+ New album**. Scroll the album list with the mouse wheel. An album is only a collection: clips can be in several albums and no file is copied.
- Album toolbar: **Select all**, **Assign to album…**, **Rename**, **Delete** (delete removes only the album and its assignments; clips stay). In album view each card has a selection box (Ctrl+click on the card also toggles it) for multi-select.
- Header: search field, filter pills (**All**, **Favorites**, **Clips**, **Screenshots**, **Long Recordings**), sort (**Newest**, **Oldest**, **Largest**, **Name**). Search also matches tag names.
- Library toolbar: **Import clips** and **Import from Medal**. Drag & drop of files or folders into the window starts an import too, and inside an album view imported clips go directly into that album.
- Tag filter row: only tags that occur in the library; click one or more tags (multiple tags = AND). It combines with the album, the tab/filter and the search.
- Tags are free names, stored lowercase, shown as small gray chips on the player/detail view and on gallery cards. Right-click a card -> **Edit tags…**: type a tag and press comma or Enter, pick from suggestions of existing tags, click a tag chip to remove it.
- Import supports `mp4`, `mkv`, `mov`, `webm`, `avi`, `m4v` (the formats of the player). Other files are skipped with a warning in the log and counted as skipped. Folders are read recursively. Files are copied into the capture/library folder (`%USERPROFILE%\Videos\saintclip` by default). Name conflicts get `name (2).mp4`; duplicates (same file name and size already in the library) are skipped. A narrow progress line shows `Importing 3/12 …` with **Cancel**. Thumbnails of imported videos are generated one after another, one per timer tick, into the existing `thumbs` cache.
- **Import from Medal** reads `%USERPROFILE%\Videos\Medal` recursively (no Medal installation or cloud needed). A game name in a folder below `Medal` or at the start of the file name (e.g. `Valorant 2024-12-19 …`) becomes a tag.
- Cards with a real preview image, duration chip, date/time and a star for favorites. Missing library files stay in the list marked **Missing** / `File not found` and are not deleted at startup.
- Previews: one small JPEG per saved video clip is written once from a single captured frame into `%APPDATA%\saintclip\thumbs` (done in the capture thread, no background job). Screenshots use the PNG itself. Old clips without a cached thumbnail fall back to the Windows shell thumbnail once while visible.
- Click a video card to open the player; a screenshot opens in the default image viewer.
- Right-click on a card: **Play**, **Open folder**, **Rename**, **Add to album** (album list plus **New album…**), **Remove from album** (inside an album view), **Edit tags…**, **Delete**. For a missing card: **Remove from library** (removes only the library entry, never the file).
- Favorites are stored in `%APPDATA%\saintclip\favorites.json` (not in `config.json`). Albums, tags and imported clip entries are stored in `%APPDATA%\saintclip\library.json` with a `version` field. A missing or broken `library.json` logs a WARN and starts with an empty library.

### Player

- Large video area, timeline, Play/Pause (also Space), Sound on/off, -5 s / +5 s (also Left/Right), star, Open folder, Delete, Back (also Esc). Files with two audio tracks get an **Audio: Game / Microphone** switch (default Game); switching keeps the playback position. Files with one audio track show no switch.
- No trimming, no editor.
- Media Foundation decoder (hardware D3D11, software fallback). Only one decoder at a time; it is released when the player closes, the window hides to the tray or the app exits.

## Settings page

The gear in the sidebar opens a full settings page with its own left sidebar: **Recording**, **Storage**, **App**. The old three-dot menu is gone.

### Recording

- **Clip settings:** Capture clips on/off; Clip 1 hotkey and length (5-120 s); extra clip hotkeys (default F10 = 60 s) with own lengths, add/remove (up to 3 extra); Long recording hotkey (F12); Bookmark hotkey (F8); Screenshot hotkey (F11); Game detection on/off.
- **Recorder:** Recording mode Always / Only in games / Hotkey on/off (toggle hotkey F7).
- **Quality:** Presets Low 360p, Standard 720p, High 1080p, Ultra 1440p, Custom. Custom: resolution (Source, 1440p, 1080p, 720p, 480p, 360p), FPS 24/30/60/120, Bitrate (slider 1-40 Mbit/s or Auto), Encoder GPU/CPU.
- **Audio:** PC audio All / Specific apps; specific apps list active audio apps and cycles volume on click (100 / 70 / 50 / 35 / 0 / 150 %); PC audio volume; Microphone (device, input level, Mic test with live level bar).
- **Separate audio tracks:** toggle (default off). On: each new clip gets two audio tracks in one MP4, track 1 is PC/game sound and track 2 is the microphone (both AAC 48 kHz stereo). Push-to-talk, mono and noise suppression apply to the microphone track; mono is applied per track. Off: one mixed track as before. If the microphone is missing or stays silent, the clip gets a silent microphone track and a short message; the recording still succeeds. The player has a track switch for these files; the editor keeps both tracks in remux and re-encode exports.
- **Monitor:** Primary monitor, all monitors side by side, single monitors.
- **Custom game settings:** per game: process name, recording mode Clips / Session / Off and own quality preset (Default, Low, Standard, High, Ultra). Empty by default; stored in `config.json` (`custom_games`).

### Storage

- **Capture folder** with folder size and free drive space, Change folder, Open folder.
- **Storage limit:** No limit (default), 1 / 5 / 10 / 25 / 50 / 100 / 200 GB or Custom (up to 500 GB). Checked only after a clip is saved (no timer): the oldest files are deleted until the folder is under the limit again.
- **Only delete long recordings** option. Long recordings use the file prefix `saintclip_long_`.
- **Use recycle bin** for Delete (default on).

### App

- **Sound alerts:** short quiet sound on clip, bookmark and screenshot (default off).
- **Overlay:** Toast on/off and corner (top left, top right, bottom left, bottom right). The toast is a topmost window and stays visible above fullscreen games.
- **Updates:** Download updates automatically (default on), Install updates automatically (default on), Check for updates. Shows the status line (`Up to date`, `Update 0.2.0 available`, `Downloading update…`, `Update ready · installs when idle`, `Update ready`, `Update failed`). With Install off, the downloaded update waits and an `Install update` button appears. The app checks GitHub Releases a few seconds after start and then every 6 hours; the only network contact is GitHub (no telemetry, no account, no upload, no other server). An update installs only when no long recording runs and the player is closed; the installer runs silently, keeps config, favorites, albums, tags, clips and autostart, and starts saintclip again (in the tray when it ran hidden there).
- **Windows:** Start with Windows (same registry entry as the installer) and Start minimized to tray.
- **Advanced:** Capture mouse cursor, Aspect ratio Monitor / 16:9 / 16:10 / 4:3 (center crop), Audio bitrate (64-320 kbit/s), Buffer size (64-1024 MB), Open logs folder, Copy log.
- **Help:** Report a bug (mailto to renderdrx@gmail.com), Open logs.

Not included (by design): cloud, uploads, account, friends, Discord, premium, devices, AI, privacy, video overlays, auto clipping, voice clipping, game switch, noise suppression, push-to-talk, mono.

### Advanced mode

Still available through Shift+click on the logo, a click on `v0.1`, or directly in the settings section **Advanced**.

## Hotkeys

| Function | Default | Behavior |
|---|---|---|
| Clip 1 | **F9** | Saves the last `clip_seconds` (default 30 s). |
| Clip 2 | **F10** | Saves its own length (default 60 s). Up to 3 extra clip hotkeys in `config.json`. |
| Screenshot | **F11** | Saves a PNG of the current frame into the clip folder; shown in the gallery as a screenshot card. While saintclip has focus, F11 toggles fullscreen instead. |
| Long recording | **F12** | Start/stop of a long recording as a normal file (`saintclip_long_....mp4`, no ring buffer). |
| Bookmark | **F8** | Sets a timestamp mark during a long recording; written to `<Name>.bookmarks.txt` next to the file. |
| Recording toggle | **F7** | Pauses/resumes recording in mode "Hotkey on/off". |

Hotkey format: F1-F12 with or without modifiers; letters, digits and other keys only with Ctrl/Alt/Shift/Win, e.g. `Ctrl+Shift+F9`, `Alt+F10`. If a combination is taken, a message appears and the old hotkey stays active. During capture the hotkey is unregistered; Esc, clicking elsewhere or losing focus restores it.

## Background behavior

- **Screen capture:** Windows Graphics Capture (WGC). Primary monitor by default; single monitors or "all monitors side by side" are selectable (one WGC stream per monitor, composed into one NV12 texture by the D3D11 video processor, no CPU compositing). Exclusive fullscreen games: when monitor capture stays black, capture falls back to a WGC window capture of the foreground game window and switches back when the monitor delivers a picture again.
- **Continuous encoding:** Media Foundation H.264. Encoder `auto`/`hardware` tries NVENC, AMD AMF, Intel Quick Sync and falls back to software H.264; `software` uses software only.
- **Ring buffer in RAM:** finished H.264 packets and AAC frames with timestamps (default last 30 s + reserve). Saving does not re-encode; the packets go straight into an MP4 (own ISO-BMFF muxer in `src/mp4.rs`). The buffer limit caps RAM (4/5 video, 1/5 audio).
- **Audio:** WASAPI loopback of the default playback device and an optional microphone, resampled to 48 kHz/stereo, mixed and muxed as AAC-LC.
- **Volume per app:** the mixer scales audio per session before AAC encoding without changing the Windows volume. In "Specific apps" mode the app list is shown; values are stored in `config.json` under `app_volumes`.
- **Game detection:** `game_mode` `always` (default), `games` ("Only in games") and `toggle` ("Hotkey on/off"). In game modes the engine checks every 5 s with a cheap process snapshot (no WMI, no extra thread). Without a game, capture and encoder stop (status `Paused`); with a game they start again. Per-game rules in `custom_games` override the mode (Clips / Session = long recording while the game runs / Off) and the quality preset for the matching process name.
- **Live restart:** resolution, FPS, encoder, quality, bitrate, cursor, aspect ratio and monitor restart only the video pipeline; microphone and audio bitrate only the audio pipeline. Clip length, PC audio volume and microphone level go live to the engine. Old pipeline threads are joined and their WGC session, frames, encoder session (with `IMFActivate::ShutdownObject`) and bridge rings are released before the new pipeline starts.
- **Profile switch bridge:** the old video ring and its audio ring move (not copy) into one bridge slot for the new encoder. The slot is owned by one place: it is freed when the new ring is full (`Previous ring buffer released; the new ring is full.`) or after one bridge save (`Previous ring buffer released after bridge save.`). After that the old rings are gone and the next clip has full length again only once the new ring has filled; a shorter save logs `Ring buffer is not full yet: ... s of ... s available; saving the available part.` and shows `Ring not full yet` in the status. A very fast second switch drops the partly filled ring and the previous bridge (logged) and starts fresh, so at most one old ring pair is in memory.
- **Audio length check:** a clip is marked `partial audio` only when the audio ring is honestly shorter than the video window. Up to 8 AAC frames (~170 ms, at least 4 frames) of jitter/latency are accepted, and the selection window is aligned to the audio ring's PTS (offset between audio and video ring) instead of comparing the edge timestamps directly.
- **Saving:** `saintclip_YYYYMMDD_HHMMSS.mp4` (UTC) into the capture folder (default `%USERPROFILE%\Videos\saintclip`), written atomically via `.part`. A long recording is stored once when it stops.
- **Crash diagnostics:** unhandled exceptions of every code and fatal first-chance exceptions are logged with code, address, thread and raw backtrace. Minidumps (`MiniDumpNormal` with exception info, threads and stacks) go to `%APPDATA%\saintclip\crashes`. Heap corruption (`0xC0000374`) and similar fail-fast codes get their dump already at first chance. Set `SAINTCLIP_FULL_DUMP=1` before starting saintclip for a full-memory dump. A status line every 10 s logs working set, private bytes, threads and handles.
- **Thumbnails:** one small JPEG per saved video clip (320x180 max) in `%APPDATA%\saintclip\thumbs`, written once from the next captured frame after saving. No thumbnail job while idle.
- **Storage limit:** checked only after a clip, screenshot or long recording was saved; deletes the oldest media files (optionally only long recordings) with the recycle bin or permanently, depending on "Use recycle bin".
- **Sound alerts:** optional (default off); short quiet system notification sound, played asynchronously on clip, screenshot, long recording and bookmark while recording alerts are enabled.

## Building

Requirements:

- Windows 10 (1903 or newer, for WGC) or Windows 11, x64
- Rust (stable) with target `x86_64-pc-windows-msvc`
- MSVC build tools (`link.exe`, `rc.exe` for the exe icon)

```powershell
cargo build --release
```

Result: `target\release\saintclip.exe` (standalone, only Windows system DLLs).

`build.rs` embeds `assets/saintclip.ico` only on native Windows hosts; cross builds skip this step (tray and window icons are drawn at runtime).

### Cross-check on Linux (without Windows)

```bash
cargo install cargo-xwin --locked
cargo xwin check --target x86_64-pc-windows-msvc
cargo xwin build --release --target x86_64-pc-windows-msvc
```

The cross build links with `lld-link` and the Windows SDK/CRT from xwin.

## Installer and autostart

Tool: **Inno Setup 6** (or 7). Install it on the PC with winget:

```powershell
winget install --id JRSoftware.InnoSetup -e -s winget --scope user
```

Build the installer (builds `saintclip.exe` in release mode first, version from `Cargo.toml`):

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
```

Result: `dist\saintclip-0.1.1-setup.exe`. With `-SkipBuild` the existing `target\release\saintclip.exe` is packaged.

- **Location:** per-user installation without admin rights into `%LOCALAPPDATA%\Programs\saintclip`. Installer language: English.
- **Shortcuts:** Start menu entry `saintclip` (with icon, so it appears in Windows search); desktop shortcut optional.
- **Startup:** checkbox "Start in the tray when Windows starts" (off by default) writes `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\saintclip` with `"<path>\saintclip.exe" --tray`. No service, no admin rights. The "Start with Windows" switch in Settings -> App changes the same entry.
- **Start with `--tray`:** no window, only tray icon, hotkeys and capture run. Double-clicking the app shows the window. "Start minimized to tray" in Settings does the same on every start.
- **Single instance:** a second start creates no second tray icon and no second capture; it brings the existing window to the front (`SW_RESTORE` when minimized); with `--tray` the second start exits silently.
- **Uninstall:** removes the program, shortcuts and the autostart entry. `%APPDATA%\saintclip` (configuration, favorites, logs, thumbnails) and the clips in `%USERPROFILE%\Videos\saintclip` are kept.

## Configuration

File: `%APPDATA%\saintclip\config.json`. It is created on first start with defaults and saved on every change in the app. Missing fields are filled with defaults, invalid values are clamped. Changes in the app take effect immediately; after editing the file by hand, restart the app.

```json
{
  "clip_seconds": 30,
  "save_dir": "",
  "microphone": "default",
  "encoder": "auto",
  "quality": "medium",
  "resolution": "720p",
  "fps": 30,
  "hotkey": "F9",
  "extra_hotkeys": [{ "key": "F10", "seconds": 60 }],
  "screenshot_hotkey": "F11",
  "long_hotkey": "F12",
  "bookmark_hotkey": "F8",
  "game_toggle_hotkey": "F7",
  "bitrate_mbps": null,
  "capture_cursor": true,
  "system_volume": 1.0,
  "microphone_volume": 1.0,
  "audio_bitrate_kbps": 192,
  "buffer_mb": 256,
  "monitor": -2,
  "toast": true,
  "toast_position": "bottom_right",
  "game_mode": "always",
  "app_volumes": [],
  "clips_enabled": true,
  "game_detection": true,
  "audio_mode": "all",
  "storage_limit_gb": 0,
  "only_delete_long": false,
  "use_recycle_bin": true,
  "sound_alerts": false,
  "start_minimized": false,
  "aspect_ratio": "monitor",
  "custom_games": []
}
```

| Field | Meaning |
|---|---|
| `clip_seconds` | Clip length of the main hotkey in seconds, 5-120. Default 30. Starts at the last keyframe before it (up to ~1 s longer). |
| `save_dir` | Capture folder. Empty = `%USERPROFILE%\Videos\saintclip`. `%VAR%` environment variables are expanded. |
| `microphone` | `"off"` = off; `"default"` = Windows default recording device; otherwise the exact device name or a partial name. |
| `encoder` | `"auto"` (hardware first, then software), `"hardware"`, `"software"`. Legacy values `"nvidia"`, `"amd"`, `"intel"` are treated like `"auto"`. |
| `quality` | `"low"`, `"medium"` (Standard), `"high"`, `"ultra"` (bitrate per pixel/frame; only used when `bitrate_mbps` is null). |
| `resolution` | `"source"`, `"1440p"`, `"1080p"`, `"720p"`, `"480p"`, `"360p"` (or any height in p). Never upscales; even width/height. |
| `fps` | Maximum frame rate 15-120; the UI offers 24/30/60/120. |
| `hotkey` | Main clip hotkey, `"F1"`-`"F12"` or a combination with `Ctrl+`, `Alt+`, `Shift+`, `Win+`. Default `"F9"`. |
| `extra_hotkeys` | More clip hotkeys with their own length, max. 3 entries, `{ "key": "F10", "seconds": 60 }`. |
| `screenshot_hotkey` | Hotkey for PNG screenshots. Default `"F11"`. |
| `long_hotkey` | Hotkey to start/stop a long recording. Default `"F12"`. |
| `bookmark_hotkey` | Hotkey for bookmarks during a long recording. Default `"F8"`. |
| `game_toggle_hotkey` | Hotkey for mode `toggle`. Default `"F7"`. |
| `bitrate_mbps` | `null` = automatic from quality; otherwise fixed 1-40 Mbit/s. |
| `capture_cursor` | Capture the mouse cursor. |
| `system_volume`, `microphone_volume` | Mixing volume, 0.0-2.0. |
| `audio_bitrate_kbps` | AAC bitrate 64-320 kbit/s, default 192. |
| `buffer_mb` | RAM limit of the ring buffer, 64-1024 MB, default 256. |
| `monitor` | `-2` = primary monitor (default), `-1` = all monitors side by side, `0`-`15` = single monitor. |
| `toast` | Toast overlay on/off. |
| `toast_position` | `"top_right"`, `"top_left"`, `"bottom_left"`, `"bottom_right"` (default). |
| `game_mode` | `"always"` (default), `"games"` (only in games), `"toggle"` (hotkey on/off). |
| `app_volumes` | Volume per app for the clip mix, max. 16 entries, `{ "name": "Discord", "volume": 0.7 }`, 0.0-2.0. |
| `clips_enabled` | Capture clips on/off. Default true. |
| `game_detection` | Game detection on/off. Default true. |
| `audio_mode` | `"all"` (all PC audio, default) or `"apps"` (specific apps, uses `app_volumes`). |
| `separate_audio_tracks` | Write two audio tracks (PC sound + microphone) into new clips instead of one mixed track. Default false. |
| `storage_limit_gb` | Storage limit in GB, 0 = no limit (default). |
| `only_delete_long` | When the limit is exceeded, only delete long recordings (`saintclip_long_`). |
| `use_recycle_bin` | Delete clips to the recycle bin. Default true. |
| `sound_alerts` | Quiet sound on clip, bookmark and screenshot. Default false. |
| `start_minimized` | Start minimized to the tray. Default false. |
| `aspect_ratio` | `"monitor"` (default), `"16:9"`, `"16:10"`, `"4:3"` (center crop). |
| `custom_games` | Per-game overrides: `{ "name": "cs2.exe", "mode": "clips" \| "session" \| "off", "quality": "default" \| "low" \| "standard" \| "high" \| "ultra" }`. |

Other files in the same folder: `saintclip.log` (rotated to `saintclip.log.old` above 1 MB), `favorites.json`, `library.json` (v1: albums, clip tags, imported clip paths and sizes; broken or missing file -> empty library + WARN, never blocks the start) and `thumbs\` (cached clip thumbnails).

## Project structure

```
src/
  main.rs       entry: console/log, DPI, configuration, start UI
  config.rs     load/save config.json, resolution, bitrate, hotkey parsing, retention/buffer, presets, game rules
  capture.rs    WGC capture (monitor selection, all monitors, window fallback), D3D11 video processor, frame repeat
  capture/      submodules: frame source, frame helpers, readback, fallback, screenshot, statistics
  audio.rs      WASAPI loopback + microphone, device/app list, per-app volume, mixer, VolumeControl
  encoder.rs    Media Foundation: video MFT selection, H.264, AAC, worker threads, generations
  buffer.rs     ring buffer for encoded packets, clip range from keyframe, live limits
  mp4.rs        ISO-BMFF muxer (ftyp/mdat/moov, avcC, esds, stts/stss/stsc/stsz/stco)
  clip.rs       assemble clips and write them atomically (clip and long recording names)
  storage.rs    folder size, drive space, storage limit, recycle bin delete
  thumbs.rs     thumbnail cache (%APPDATA%\saintclip\thumbs), NV12 thumbnail
  engine.rs     wire pipelines, live restart, save/shot/long/bookmark, game detection and rules, status
  player.rs     in-app player (Media Foundation hardware decode, audio via waveOut)
  game.rs       game detection (process snapshot, fullscreen window, known games)
  screenshot.rs PNG/JPEG writing (WIC) and NV12 to BGRA
  favorites.rs  favorites list (favorites.json)
  library.rs    library.json (v1): albums, tags, imported clips; import helpers (supported formats, recursive scan, duplicate/conflict names, Medal game tags)
  autotune.rs   hardware detection and recommendation rules ("Set up PC")
  gallery.rs    clip list (MP4/PNG), sorting, duration from MP4 (mvhd), date/duration formatting
  theme.rs      detect Windows theme, colors, DWM title bar
  toast.rs      overlay toast (own popup window, GDI, 2 s, topmost)
  tray.rs       tray icon (monochrome, drawn at runtime), context menu
  ui/
    mod.rs      app state, events, hit tests, popups, hotkeys, player view, window, timer, fullscreen
    layout.rs   layout of main, settings and player views (logical pixels, DPI scaling)
    draw.rs     Direct2D/DirectWrite renderer, gallery thumbnails, player bitmap
  log.rs        log file + console
  util.rs       UTC timestamps and file names
build.rs        icon/version info in the EXE (Windows host only)
assets/saintclip.ico   monochrome icon
```

## Checked in the cloud (Linux)

1. `cargo xwin check --target x86_64-pc-windows-msvc` - compiles without errors or warnings.
2. `cargo xwin build --release --target x86_64-pc-windows-msvc` - release EXE built: `saintclip.exe` (PE32+ GUI, x86-64).
3. Unit tests of the platform-independent modules (config, presets, game rules, retention/buffer, clip names, thumbnails, storage helpers, duration parsing, sorting, autotune, favorites, game names, NV12 to BGRA, library albums/tags/import helpers) were type-checked with `cargo xwin check --tests`; the Windows test binary cannot run on Linux.

Not executed (Windows runtime): Direct2D drawing, theme switch, mouse/keyboard hit tests, popups, hotkey input, folder dialog, thumbnails, toast, WGC with monitor selection and "all monitors", Media Foundation encoders and decoders, WASAPI, tray, live restarts, game detection, screenshot PNG, long recording, recycle bin.

## To test on the Windows PC (lus)

- [ ] Start: window draws correctly (dark and light), texts readable, title bar tinted; theme changes live while running.
- [ ] Window: maximize button in the title bar, double-click on the title bar maximizes, resize from edges; F11 toggles fullscreen, Esc leaves fullscreen.
- [ ] Layout at 1280x720, 1920x1080 and maximized: sidebar, recorder panel, gallery cards, settings page and player all clean; no overlapping controls.
- [ ] DPI scaling 100 %, 125 %, 150 %: layout, sliders, popups, cards, player.
- [ ] Second start with minimized window: restored and brought to front, no second tray icon, no second capture.
- [ ] Recorder panel: status `Recording` / `Paused` / `Waiting for game` / game name; mic level moves; quick buttons Clip, Long, Shot; big Save clip button; "Set up PC" result and that capture continues with the new settings.
- [ ] Hotkeys: F9 (30 s), F10 (60 s), F11 screenshot, F12 long recording, F8 bookmark, F7 toggle; change hotkeys in Settings -> Recording (conflict message, Esc cancels).
- [ ] Clip settings: "Capture clips" off disables saving and shows a hint.
- [ ] Quality presets Low 360p, Standard 720p, High 1080p, Ultra 1440p, Custom (resolution, 24/30/60/120 fps, bitrate slider, Auto, GPU/CPU); changes apply without restart.
- [ ] Audio: All PC audio vs. Specific apps (click cycles 100/70/50/35/0/150 %), microphone device, input level, Mic test bar moves when speaking.
- [ ] Monitor: primary, all side by side, single monitor.
- [ ] Custom game settings: add a game (e.g. `cs2.exe`), modes Clips / Session / Off and quality; verify status and recording when the game starts and ends; remove entry.
- [ ] Storage: change folder, folder size and free drive space, limit (e.g. 1 GB) deletes oldest files after saving, "Only delete long recordings", "Use recycle bin" (default: files go to the recycle bin; also for right-click Delete).
- [ ] App: sound alerts off by default, optional quiet sound on clip/bookmark/screenshot; toast on/off and 4 corners, visible above a fullscreen game; Start with Windows (same entry as installer), Start minimized to tray.
- [ ] Advanced: capture mouse cursor, aspect ratio Monitor/16:9/16:10/4:3 (picture cropped, not squeezed), audio bitrate, buffer size, Open logs folder, Copy log.
- [ ] Help: Report a bug opens the mail app to renderdrx@gmail.com; Open logs opens `%APPDATA%\saintclip`.
- [ ] Sidebar: Library / Favorites counts, Albums list (All clips + named albums with counts, New album, rename/delete), gear opens settings, storage display, `v0.1` and Shift+click on the logo open Settings -> Advanced.
- [ ] Gallery: search (also tag names), filters All/Favorites/Clips/Screenshots/Long Recordings, sort Newest/Oldest/Largest/Name; cards show thumbnails (JPEG in `thumbs` for videos, PNG for screenshots), duration, date, star, small tag chips; right-click menu Play / Open folder / Rename / Add to album / Remove from album / Edit tags… / Delete; rename keeps the extension and moves the thumbnail plus album/tag metadata; wheel scrolling; empty states.
- [ ] Albums: create, rename, delete (clips stay), assign via right-click and via multi-select + Assign to album… in album view; a clip can be in several albums; All clips is not deletable; album view shows only its clips and opens the player normally.
- [ ] Tags: edit tags with comma/Enter, lowercase storage, remove chips, suggestions from existing tags; tag filter row shows only occurring tags, AND for multiple tags, combines with album/favorites/search; chips in player/detail and cards.
- [ ] Import: Import clips (multiple files), drag & drop files and folders (recursive), unsupported files skipped and reported, conflict names `name (2).mp4`, duplicates (same name + size) skipped, final message `X imported, Y skipped.`, progress line with Cancel, thumbnails appear one after another; in album view imports land in that album.
- [ ] Medal import: `Import from Medal` reads `%USERPROFILE%\Videos\Medal` recursively, folder/file game names become lowercase tags, missing Medal folder shows a clear message.
- [ ] Library persistence: albums/tags/imported paths in `%APPDATA%\saintclip\library.json` with version; restart keeps them; corrupt/missing `library.json` logs WARN and starts empty; deleted/missing files show as Missing and `Remove from library` removes only the entry, not the file.
- [ ] Many clips: import ~50+ clips, check progress stays responsive, memory stays low, scrolling/sidebar albums stays usable, thumbnails generate slowly one by one.
- [ ] Player: open video, Play/Pause, Space, -5 s / +5 s, timeline seek, sound on/off, star, Open folder, Delete, Back/Esc; no decoder left after closing; CPU back to idle.
- [ ] Fullscreen game: capture keeps running, Alt+Tab does not kill it, log for black frames / window fallback, toast above the game.
- [ ] Persistence: all settings survive a restart in `config.json`; an old `config.json` without the new fields is extended without overwriting values.
- [ ] Tray: monochrome icon, menu (Show window, Open clips folder, Settings (config.json), Exit), tooltip in English; X hides to tray, Exit quits.
- [ ] Idle RAM/CPU/GPU usage with default settings, during a 120 s / 1024 MB buffer and during a long recording.
- [ ] Exe icon in Explorer (native Windows build with `rc.exe` only).

## Known limits (v0.1)

- No window/screen picker, only whole monitors; a monitor resolution change at runtime is not detected automatically (the video pipeline restarts on a settings change, auto setup or game scene change).
- No cloud, no upload, no login, no telemetry. The only network connection is the update check and the installer download from GitHub Releases (`renderdrx-cmd/saintclip`); no other server is contacted.
- Hardware encoders run via Media Foundation; if a vendor MFT rejects system memory input, the software fallback is used (check the log).
- Old clips without a cached thumbnail use the Windows shell thumbnail; without a codec/provider the card shows an "MP4" placeholder.
- Game detection is a heuristic (known process names or a fullscreen window of another process); borderless windowed games are recognized by process name.
- Per-app volume uses Windows process loopback (Windows 10 2004 or newer) and starts one capture thread per active audio app only when app values are set.
- A long recording keeps its encoded packets in RAM until it stops; the file is written when it stops.
- No code signing; Windows SmartScreen may warn on first start.
