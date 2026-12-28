# saintclip

Lightweight clipping software for Windows: a Medal-style layout for weak PCs.
A single EXE. No Electron and no webview.

**Status:** v0.1.5.

**Network and privacy:** saintclip does not upload anything and needs no account.
It has no cloud storage and no telemetry. The only network requests are the
automatic update check against the GitHub Releases API and the installer
download from GitHub Releases (`renderdrx-cmd/saintclip`). Discord Rich Presence
uses the local Discord IPC pipe only and sends nothing over the network.
Everything else stays on the PC.

The UI follows the structure of the Medal app (sidebar, recorder panel, gallery,
player, clip editor, settings page) with a monochrome palette. The code targets
Windows and is cross-checked on Linux with `cargo-xwin` for
`x86_64-pc-windows-msvc`. The Windows runtime (Direct2D UI, WGC, encoders, audio,
tray, hotkeys, toast, player, thumbnails) must be tested on the target PC - see
the checklist below.

## Screenshots

![Library in dark theme](docs/screenshots/library_dark.png)

Library in dark theme.

![Library in light theme with a saved-clip toast](docs/screenshots/library_light.png)

Library in light theme with a saved-clip toast.

![Library at 150 % DPI scale](docs/screenshots/library_dpi150_dark.png)

Library at 150 % DPI scale.

![Player in light theme](docs/screenshots/player_light.png)

Player in light theme.

![Clip editor](docs/screenshots/editor_light.png)

Clip editor.

![Photo view](docs/screenshots/photo_dark.png)

Photo view with the arrow buttons.

![Recording Audio settings in dark theme](docs/screenshots/settings_audio_dark.png)

Recording Audio settings in dark theme.

![Recording Audio settings in light theme](docs/screenshots/settings_audio_light.png)

Recording Audio settings in light theme.

![Delete confirmation dialog in dark theme](docs/screenshots/dialog_delete_dark.png)

Delete confirmation dialog in dark theme.

![Delete confirmation dialog in light theme](docs/screenshots/dialog_delete_light.png)

Delete confirmation dialog in light theme.

## Features

- **Clips, screenshots and long recordings:** ring buffer in RAM, save without
  re-encoding; long recordings are written as normal MP4 files when they stop.
- **Hardware encoders:** Intel Quick Sync (QSV), NVIDIA NVENC and AMD AMF via
  Media Foundation, with automatic software H.264 fallback.
- **Capture quality:** resolution Native, 4K, 1440p, 1080p or 720p; 30, 60, 120
  or 144 fps with encoder and monitor checks; bitrate 500-50000 kbit/s.
- **Separate audio tracks:** PC/game sound and microphone as two AAC tracks in
  one MP4, with a track switch in the player.
- **Audio extras:** mono output, push-to-talk key and microphone noise
  suppression; per-app volume and PC audio on/off.
- **Voice clipping:** start a clip with a spoken phrase using offline Windows
  speech recognition (off by default).
- **Overlays:** webcam picture and a keyboard/mouse click overlay, both drawn
  into the recorded video.
- **Clip editor:** trim without re-encoding when the start is on a keyframe,
  slow motion (0.5x, 0.25x), text and stickers, export check.
- **Library:** albums, tags, favorites, search, filters, sorting, import of
  local videos and Medal folders, multi-select and a card menu (three-dot
  button and right click).
- **Game folders and auto tags:** clips are saved in a game subfolder
  (`<Save folder>/Valorant/...`, unknown games in `Other Games`); the game name
  becomes a tag, and `chess.com` is added for chess.com browser windows.
- **Game sessions:** a long recording split across scene changes is grouped
  into one card (Session) in the library; per-game recording mode and quality.
- **Storage:** "Save clips to:" target folder, multiple watched library folders,
  storage limit with optional recycle bin delete.
- **Settings like Medal:** left sidebar groups **RECORDING**, **STORAGE** and
  **APP SETTINGS**, with **Search Settings**; the Audio page is titled
  **Recording Audio**.
- **Tray, hotkeys, toast:** configurable hotkeys, tray menu, toast in four
  corners above fullscreen games.
- **Automatic updates:** check, download and install from GitHub Releases
  (switches and a Check button).
- **Discord Rich Presence:** "Clipping with saintclip" with the current game or
  recording state, through the local Discord pipe only.

## Look and theme

Monochrome, quiet, drawn with Direct2D/DirectWrite (no standard controls). The
window follows the Windows theme automatically (light/dark, no toggle). Font:
Segoe UI.

- **Dark:** background `#0e0e0e`, text `#e9e9e9`, secondary `#8a8a8a`, dimmed
  `#6f6f6f`, lines/surfaces `#2c2c2c`.
- **Light:** background `#f4f4f2`, text `#141414`, secondary `#5f5f5f`,
  lines/surfaces `#dcdcda`.
- The title bar is tinted via DWM. No shadows, gradients, colored badges or
  colored icons; accent surfaces use the text color.

## Window

- Standard window: maximize button in the title bar, double-click on the title
  bar maximizes, resizable from every edge.
- **F11** toggles fullscreen; **Esc** leaves fullscreen.
- Minimum client size is 1024 x 560 logical pixels; the layout is clean at
  1280 x 720, 1920 x 1080 and maximized, including the player and editor.
- Closing the window hides it to the tray. Quit from the tray menu.
- Tray menu: **Save clip (hotkey)**, **Show window**, **Open clips folder**,
  **Settings**, **Exit**. The tooltip shows the status and the save hotkey.
- Second start: brings the existing window to the front; with `--tray` it exits
  silently. There is never a second tray icon or capture session.
- `saintclip.exe --exit` asks the running instance to exit cleanly (used by the
  installer).

## Main window

### Sidebar (left)

- **Library** and **Favorites** with item counts.
- **Albums** section: **All clips** (the normal library, not deletable), every
  named album with its clip count, and **+ New album**. Scroll the list with the
  mouse wheel. An album is only a collection: clips can be in several albums and
  no file is copied.
- Bottom: storage display (`Storage: <used> · <free drive space>`), app
  version (`v0.1.5`) and the gear (**Settings**).
- Shift+click on the logo or a click on `v0.1.5` opens Settings -> **Updates**.

### Recorder panel (top)

- Status: `Recording`, `Recording: <game name>`, `Paused`, `Waiting for game`,
  `Long recording`, `Error` or `Capture off`.
- Small microphone level bar.
- Quick buttons: **Clip** (main clip hotkey), **Long** (long recording hotkey),
  **Shot** (screenshot hotkey).
- The status line shows the main hotkey and the clip length; a clip is saved
  with the main hotkey only.
- Message line for the last save, errors and hints.
- The PC auto-tune button (**Auto-tune for this PC**) is in Settings -> Quality.

### Library (gallery)

- Header: search field (matches file names and tag names), filter pills
  (**All**, **Favorites**, **Clips**, **Screenshots**, **Long Recordings**), sort
  (**Newest**, **Oldest**, **Largest**, **Name**).
- Toolbar: **Import clips** and **Import from Medal**. Drag & drop of files or
  folders into the window starts an import too; inside an album view imported
  clips go directly into that album.
- Album view toolbar: **Select all**, **Assign to album… (N)**, **Rename**,
  **Delete** (delete removes only the album and its assignments; clips stay).
- Tag filter row: only tags that occur in the library. Click one or more tags
  (multiple tags = AND). It combines with the album, the filter and the search.
- Tags are free names, stored lowercase, shown as small gray chips on gallery
  cards and in the player. **Edit tags…** (card menu): type a tag and press
  comma or Enter, pick from suggestions of existing tags, click a tag chip to
  remove it.
- Cards show a preview image, duration chip, date/time, a star for favorites,
  tag chips, a **no audio** chip when the saved clip has no signal, and a
  `Session · N parts` badge for multi-part long recordings. A three-dot button
  on each card opens the same menu as right click.
- Click a video card to open the player; a screenshot opens in the photo view
  (back and next with the arrow buttons or Left/Right). Multi-select: click the
  checkbox on a card or Ctrl+click a card. A selection bar appears with
  **Select all**, **Add to album…**, **Favorite / Unfavorite**, **Delete** and
  **Clear**. Keyboard: Tab moves focus, arrows move between cards, Space toggles
  the checkbox, Enter opens, Ctrl+A selects all visible clips, Delete deletes
  the selection, the menu key opens the card menu.
- Card menu (three-dot button or right click): **Open**, **Edit** (videos, one
  part), **Open folder**, **Copy path**, **Copy clip** (videos) or **Copy
  screenshot** (screenshots), **Rename**, **Add to album**, **Remove
  from album** (inside an album view), **Edit tags…**, **Delete**. **Copy clip**
  and **Copy screenshot** put the file into the Windows clipboard like Explorer's
  Copy, so it can be pasted with Ctrl+V in Discord, chats or Explorer. **Delete**
  opens a confirmation dialog with **Cancel** and **Delete**; Esc cancels.
  Sessions show **Edit** disabled with the note that trim is not available for
  sessions.
- Import supports `mp4`, `mkv`, `mov`, `webm`, `avi`, `m4v`. Other files are
  skipped with a warning in the log and counted as skipped. Folders are read
  recursively. Files are copied into the capture/library folder
  (`%USERPROFILE%\Videos\saintclip` by default). Name conflicts get
  `name (2).mp4`; duplicates (same file name and size already in the library)
  are skipped. A progress line shows `Importing 3/12: name …` with **Cancel**.
  Thumbnails of imported videos are generated one after another.
- **Import from Medal** reads `%USERPROFILE%\Videos\Medal` recursively (no
  Medal installation or cloud needed). A game name in a folder below `Medal` or
  at the start of the file name (e.g. `Valorant 2024-12-19 …`) becomes a tag.
- Library files that no longer exist are removed from the library on the next
  rescan (the file itself is never deleted by the library).
- Favorites are stored in `%APPDATA%\saintclip\favorites.json` (not in
  `config.json`). Albums, tags, import entries, no-audio flags and session ids
  are stored in `%APPDATA%\saintclip\library.json` with a `version` field. A
  missing or broken `library.json` logs a WARN and starts with an empty library.
- Previews: one small JPEG per saved video clip is written once from a captured
  frame into `%APPDATA%\saintclip\thumbs`. Screenshots use the PNG itself. Other
  videos (external, trimmed or older clips without a cached thumbnail) use the
  Windows shell thumbnail while visible.

### Player

- Large video area, timeline, Play/Pause (also Space), Sound on/off, -5 s /
  +5 s (also Left/Right), time, star, **Edit**, Open folder, fullscreen, Delete,
  Back (also Esc). Tag chips and a **no audio** chip appear above the video.
- Hover over the sound button to open a compact vertical volume bar; drag,
  click or use the mouse wheel for 0-100 % (live), and mute remembers the last
  level. Drag to 0 mutes; the icon shows mute, low or full.
- Audio is streamed from the file during playback, so long clips open quickly
  and the audio is not loaded into RAM at once.
- Files with two audio tracks get an **Audio: Game / Audio: Microphone** switch
  (default Game); switching keeps the playback position. Files with one audio
  track show no switch.
- Media Foundation decoder (hardware D3D11, software fallback). Only one decoder
  at a time; it is released when the player closes, the window hides to the tray
  or the app exits.

### Clip editor

Open a video in the player and click **Edit** (or **Edit** in the card menu).

- Timeline with In and Out handles; drag them or click the timeline. Preview
  plays only the trim range and loops at Out. Space plays/pauses. Left/Right
  move the selected In/Out handle (Shift = 1 s).
- **Text:** type up to 40 characters, size Small/Medium/Large, color White or
  Black, **Clear**. Click the preview, then use the arrow keys to move text or
  sticker.
- **Sticker:** None, Circle, Square, Cross, Star.
- **Speed:** Normal, 0.5x, 0.25x (slow motion).
- **Save clip:** when the trim start is on (or within 50 ms of) a keyframe and
  no text, sticker or speed change is used, the clip is copied without
  re-encoding. Otherwise it is re-encoded with the hardware encoder (software
  fallback) and AAC audio. The info line shows which method will be used.
- The original file stays unchanged; the new file is saved next to the source
  clip in its folder, named `saintclip_<timestamp>_trim.mp4` (or `_trim_2.mp4`
  etc. on a name conflict).
- **Export check:** the completed file is validated before it is reported as
  saved (video header, non-empty samples, complete video track, audio track
  count and audio/video duration match). If one encoder fails, the next encoder
  is tried. Editor trim and both audio tracks are kept in remux and re-encode
  exports.
- Trim is not available for photo cards or multi-part sessions.

## Settings page

The gear in the sidebar opens a full settings page with its own left sidebar:
**Search Settings** field, three groups, and the version at the bottom.

- **RECORDING:** Capture Hotkeys, Recorder Settings, Quality, Audio (page title
  **Recording Audio**), Video Overlays, Screen Recording, Custom Game Settings.
- **STORAGE:** PC Storage, Library.
- **APP SETTINGS:** Video Editor, Sound Alerts, Overlay, General, Advanced,
  Updates, Help / Feedback.

The sidebar is compact and scrolls with the mouse wheel when the window is small
or the DPI scale is high (for example 150 %).

### Capture Hotkeys

- Clip 1 hotkey and length (5-120 s); extra clip hotkeys (default F10 = 60 s)
  with own lengths, add/remove (up to 3 extra); Long recording hotkey (F12);
  Bookmark hotkey (F8); Screenshot hotkey (F11).
- Click a hotkey field and press the new combination. **Esc** cancels the
  capture; **Esc** during capture clears that hotkey. If a combination is
  already in use, a message appears and the old hotkey stays active.

### Recorder Settings

- **Capture clips** on/off; **Game detection** on/off.
- **Recording mode:** Always, Only in games, Hotkey on/off (with the toggle
  hotkey, default F7).

### Quality

- **Profile:** Quality, Balanced, Potato, Custom. The page shows the profile
  summary, current resolution/frame rate/bitrate/buffer and the estimated RAM
  use (warning above about 1 GB).
- **Resolution:** Native, 4K, 1440p, 1080p, 720p (never upscales).
- **Frame rate:** 30, 60, 120, 144 fps. Options are greyed out with a reason
  when the monitor refresh rate is lower or the encoder cannot encode that
  resolution and frame rate.
- **Bitrate** slider (500-50000 kbit/s), **Encoder** GPU / CPU.
- **Auto-tune for this PC:** detects CPU cores, RAM, GPU/VRAM and hardware
  encoders and applies the best profile (Quality, Balanced or Potato). Clip
  length, save folder, audio, hotkeys, monitor and toast stay unchanged.
- **Audio bitrate** slider (64-320 kbit/s).

### Audio (page title: Recording Audio)

- **Audio Processes:** All apps or Specific apps.
- Rows for **Game Audio**, **Microphone**, **saintclip Sound** and each app that
  plays audio: checkbox to include it and volume slider (0-200 %). The app list
  fills while apps play audio.
- **Separate audio tracks:** toggle (default off). On: each new clip gets two
  audio tracks in one MP4, track 1 is PC/game sound and track 2 is the
  microphone (both AAC 48 kHz; mono if Mono is on). Push-to-talk, mono and noise
  suppression apply to the microphone track. Off: one mixed track. If the
  microphone is missing or stays silent, the clip gets a silent microphone track
  and a short message; the recording still succeeds. Two completely silent
  tracks are reported as "silent audio tracks" and the card gets a **no audio**
  chip. The player has a track switch for these files; the editor keeps both
  tracks in remux and re-encode exports.
- **Microphone:** device dropdown, **Mic test (live level)** with input level
  bar.
- **Audio extras:** **Mono** (one audio channel), **Push to talk** with a single
  key (default V; microphone is mixed in only while the key is held), **Noise
  suppression** (soft gate and high-pass filter on the microphone; no ML model).
- **Voice clipping:** toggle (default off; disabled when no speech language is
  installed). Offline Windows speech recognition with fixed phrases: "clip
  that", "clip this", "save clip", "clip it"; a German speech pack also accepts
  "clip das" and "clip speichern". Pauses while the player/editor is open and
  during a long recording. The status line shows `Voice clipping: off`,
  `listening`, `paused`, `starting…`, `microphone in use`, or the missing
  language hint. No network is used.

### Video Overlays

- **Webcam:** toggle (off by default), camera device, size Small/Medium/Large,
  corner Top left / Top right / Bottom left / Bottom right, **Mirror**. The
  camera picture is composited into the recorded video (no overlay window); the
  camera runs only while capture is active (15 fps).
- **Input overlay:** toggle (off by default), position, size Small/Medium/Large,
  **Keys** and **Mouse clicks** toggles. Shows up to 3 recent keys or clicks for
  about 1 s, then fades out. Events are kept in memory only, never stored or
  sent.

### Screen Recording

- Monitor dropdown: primary monitor, all monitors side by side, or a single
  monitor.
- **Capture mouse cursor**, **Aspect ratio** Monitor / 16:9 / 16:10 / 4:3
  (center crop).

### Custom Game Settings

- Per game: recording mode **Clips** / **Session** / **Off** and quality
  **Default** / **Low** / **Standard** / **High** / **Ultra**.
- **Add game from .exe file…** opens a file picker; the game name comes from the
  file. **Remove game** deletes the entry. Empty by default; stored in
  `config.json` (`custom_games`).

### PC Storage

- **Capture folder** with used clips size and free drive space, **Change
  folder**, **Open folder**.
- **Storage limit:** No limit (default) or 1 / 5 / 10 / 25 / 50 / 100 / 200 GB,
  or **Custom** (slider 1-500 GB). Checked only after a clip, screenshot or long
  recording is saved: the oldest files are deleted until the folder is under the
  limit again.
- **Only delete long recordings** and **Use recycle bin** (default on).

### Library

- **Watched folders:** lists the folders shown in the gallery with **Remove**
  and **Add folder…**. Subfolders are read down to 3 levels (game subfolders
  included), maximum 2000 directory entries per watched folder. Files stay on
  disk when a folder is removed.
- **Save clips to:** target folder for new clips, screenshots and long
  recordings. If the target folder is missing or not writable, the file is
  saved to the default folder with a message; the message is also written to the
  log.

### Video Editor

- No separate settings: trim, text, stickers, slow motion and export check are
  in the clip editor.

### Sound Alerts

- **Sound alerts** (default off): short quiet sound on clip, bookmark and
  screenshot. Volume and on/off for the sound inside the clip are in Settings ->
  Audio (**saintclip Sound**).

### Overlay

- **Toast** on/off (default on) and corner (Top left, Top right, Bottom left,
  Bottom right). The toast is a topmost window and stays visible above
  fullscreen games. Short clips show the reason, e.g.
  `Clip saved: 1.8 s (buffer was still filling; 30 s requested)`.

### General

- **Discord:** **Show what I'm doing on Discord** (default on) and a status line
  (`Discord: connected`, `Discord: not running`, `Discord: off`). The activity
  shows **Clipping with saintclip** and the state `In <game>`, `Recording` or
  `Idle`. It uses the local Discord IPC pipe only (no network, no login) and
  retries every 30 s while Discord is not running.
- **Settings backup:** **Save settings…** and **Load settings…** write or read a
  JSON file with all settings (profiles, hotkeys, paths, audio and the rest).
- **Windows:** **Start with Windows** (same registry entry as the installer) and
  **Start minimized to tray**.

### Advanced

- **Buffer size (RAM)** slider (64-1024 MB, default 256) with estimated RAM use.
- **Open logs folder**, **Copy log**.

### Updates

- **Download updates automatically** (default on), **Install updates
  automatically** (default on), **Check for updates**.
- Status: `Not checked yet`, `Checking for updates…`, `Up to date`,
  `Update <version> available`, `Downloading update…`,
  `Update ready (installs when idle)`, `Update <version> ready`,
  `Update failed. Try again later.`
- With auto download off, an available update shows **Download update**. With
  auto install off, a downloaded update waits and shows **Install update**.
- The app checks GitHub Releases about 3 s after start and then every 6 hours.
  No telemetry, no account, no upload, no other server.
- An update is downloaded into `%LOCALAPPDATA%\saintclip\updates` and checked
  against the release size and SHA-256 digest when GitHub provides one. It
  installs only when no long recording runs and the player/photo view is closed.
  The installer runs silently (`/VERYSILENT /AUTOUPDATE=1`, plus `/TRAY=1` when
  the app was hidden in the tray), keeps config, favorites, albums, tags, clips
  and autostart, and starts saintclip again.

### Help / Feedback

- **Report a bug**: opens an email to renderdrx@gmail.com with the app version.
- **Open logs**: opens `%APPDATA%\saintclip`.

## Hotkeys

| Function | Default | Behavior |
|---|---|---|
| Clip 1 | **F9** | Saves the last `clip_seconds` (default 30 s). |
| Clip 2 | **F10** | Saves its own length (default 60 s). Up to 3 extra clip hotkeys (`extra_hotkeys`). |
| Screenshot | **F11** | Saves a PNG of the current frame into the clip folder (game subfolder included), shown in the gallery as a photo card. While saintclip has focus, F11 toggles fullscreen instead. |
| Long recording | **F12** | Start/stop of a long recording as a normal file (`saintclip_long_....mp4`, no ring buffer). |
| Bookmark | **F8** | Sets a timestamp mark during a long recording; written to `<Name>.bookmarks.txt` next to the file. |
| Recording toggle | **F7** | Pauses/resumes recording in mode "Hotkey on/off". |
| Push to talk | **V** | Single key; hold to mix in the microphone (when Push to talk is on). |
| Fullscreen | **F11** | Toggles fullscreen while the saintclip window has focus; Esc leaves fullscreen. |

Hotkey format: F1-F12 with or without modifiers; letters, digits and other keys
only with Ctrl/Alt/Shift/Win, e.g. `Ctrl+Shift+F9`, `Alt+F10`. Push to talk is
one single key and must not conflict with another hotkey. During capture the
hotkey is unregistered; Esc, clicking elsewhere or losing focus restores it.

## Background behavior

- **Screen capture:** Windows Graphics Capture (WGC). Primary monitor by default;
  single monitors or "all monitors side by side" are selectable (one WGC stream
  per monitor, composed into one NV12 texture by the D3D11 video processor, no
  CPU compositing). Exclusive fullscreen games: when monitor capture stays
  black, capture falls back to a WGC window capture of the foreground game
  window and switches back when the monitor delivers a picture again.
- **Continuous encoding:** Media Foundation H.264. Encoder `auto`/`hardware`
  tries hardware MFTs first (Intel Quick Sync / QSV, NVIDIA NVENC, AMD AMF, in
  the order Media Foundation lists them) and falls back to software H.264;
  `software` uses the software encoder only. Resolution and frame rate are
  checked against the encoder; unsupported choices are greyed out in Settings.
- **Ring buffer in RAM:** finished H.264 packets and AAC frames with timestamps
  (default last 30 s + reserve). The buffer limit caps RAM (4/5 video, 1/5
  audio). Saving does not re-encode; the packets go straight into an MP4 (own
  ISO-BMFF muxer in `src/mp4.rs`).
- **Audio:** WASAPI loopback of the playback audio and an optional microphone,
  resampled to 48 kHz/stereo, mixed and muxed as AAC-LC (or two AAC-LC tracks
  with Separate audio tracks).
- **Volume per app:** the mixer scales audio per session before AAC encoding
  without changing the Windows volume. In "Specific apps" mode the app list is
  shown; values are stored in `config.json` under `app_volumes`.
- **Game detection:** `game_mode` `always` (default), `games` ("Only in games")
  and `toggle` ("Hotkey on/off"). In game modes the engine checks every 5 s with
  a cheap process snapshot (no WMI, no extra thread). Without a game, capture
  and encoder stop (status `Paused` / `Waiting for game`); with a game they
  start again. Per-game rules in `custom_games` override the mode (Clips /
  Session = long recording while the game runs / Off) and the quality preset for
  the matching process name.
- **Game subfolders and tags:** a clip, screenshot or long recording is saved in
  a subfolder named after the detected game (`<Save folder>/Valorant/...`).
  Game names are cleaned for display and folder names (for example
  `VALORANT-Win64-Shipping` -> `Valorant`, `cs2` -> `Counter-Strike 2`,
  `FortniteClient-Win64-Shipping` -> `Fortnite`; unknown names use a cleaned
  title-case stem). If no game is detected, the folder is `Other Games`. The
  same name is added as a tag. When no game is detected but the foreground
  browser window title contains `chess.com`, the tag `chess.com` is added (and
  used as the folder name). If the game folder cannot be created, the file stays
  in the base folder and the message is logged.
- **Long recording sessions:** long recordings that belong to one game session
  (multiple segments with the same session id) are shown as one card with
  `Session · N parts`; delete and tags apply to the whole session. Trim is not
  available for sessions.
- **Live restart:** resolution, FPS, encoder, quality, bitrate, cursor, aspect
  ratio, monitor, webcam and input overlay restart only the video pipeline;
  microphone and audio bitrate only the audio pipeline. Clip length, PC audio
  volume and microphone level go live to the engine. Old pipeline threads are
  joined and their WGC session, frames, encoder session (with
  `IMFActivate::ShutdownObject`) and bridge rings are released before the new
  pipeline starts.
- **Profile switch bridge:** the old video ring and its audio ring move (not
  copy) into one bridge slot for the new encoder. If a full fallback ring pair
  already exists and the current ring is not full yet, the existing bridge is
  kept and only the fresh ring is dropped. The bridge is freed when the new ring
  is full (`Previous ring buffer released: the new ring is full.`) or after one
  bridge save (`Previous ring buffer released after bridge save.`). After that
  the next clip has full length only once the new ring has filled; a shorter save
  logs `Ring buffer is not full yet: ... s of ... s available; saving the
  available part.` and shows a reason in the toast. A very fast second switch
  drops the partly filled ring and the previous bridge (logged) and starts
  fresh, so at most one old ring pair is in memory.
- **Switching Separate audio tracks:** turning it on or off does not refill the
  audio ring. The existing audio ring content is kept, so the first clip after
  the switch still has sound (the microphone ring starts being filled).
- **Audio length check:** a clip is marked `partial audio` only when the audio
  ring is honestly shorter than the video window. Up to 8 AAC frames (~170 ms,
  at least 4 frames) of jitter/latency are accepted, and the selection window is
  aligned to the audio ring's PTS instead of comparing edge timestamps directly.
- **Saving:** `saintclip_YYYYMMDD_HHMMSS.mp4` (UTC) into the capture folder
  (default `%USERPROFILE%\Videos\saintclip`), inside the game subfolder, written
  atomically via `.part`. A long recording is stored once when it stops.
- **Crash diagnostics:** unhandled exceptions of every code and fatal
  first-chance exceptions are logged with code, address, thread and raw
  backtrace. Minidumps (`MiniDumpNormal` with exception info, threads and
  stacks) go to `%APPDATA%\saintclip\crashes`. Heap corruption (`0xC0000374`)
  and similar fail-fast codes get their dump already at first chance. Set
  `SAINTCLIP_FULL_DUMP=1` before starting saintclip for a full-memory dump. A
  status line every 10 s logs working set, private bytes, threads and handles.
- **Thumbnails:** one small JPEG per saved video clip (320x180 max) in
  `%APPDATA%\saintclip\thumbs`, written once from the next captured frame after
  saving. No thumbnail job while idle.
- **Storage limit:** checked only after a clip, screenshot or long recording was
  saved; deletes the oldest media files (optionally only long recordings) with
  the recycle bin or permanently, depending on "Use recycle bin".
- **Sound alerts:** optional (default off); short quiet system notification
  sound, played asynchronously on clip, screenshot, long recording and bookmark
  while recording alerts are enabled.

## Building

Requirements:

- Windows 10 (1903 or newer, for WGC) or Windows 11, x64
- Rust (stable) with target `x86_64-pc-windows-msvc`
- MSVC build tools (`link.exe`, `rc.exe` for the exe icon)

```powershell
cargo build --release
```

Result: `target\release\saintclip.exe` (standalone, only Windows system DLLs).

`build.rs` embeds `assets/saintclip.ico` only on native Windows hosts; cross
builds skip this step (tray and window icons are drawn at runtime).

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

Build the installer (builds `saintclip.exe` in release mode first, version from
`Cargo.toml`):

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
```

Result: `dist\saintclip-0.1.5-setup.exe`. With `-SkipBuild` the existing
`target\release\saintclip.exe` is packaged.

- **Location:** per-user installation without admin rights into
  `%LOCALAPPDATA%\Programs\saintclip`. Installer language: English.
- **Shortcuts:** Start menu entry `saintclip` (with icon, so it appears in
  Windows search); desktop shortcut optional (unchecked by default in the
  installer).
- **Startup:** task "Start in the tray when Windows starts" (checked once by
  default on a first install) writes
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\saintclip` with
  `"<path>\saintclip.exe" --tray`. No service, no admin rights. The "Start with
  Windows" switch in Settings -> General changes the same entry.
- **Silent install:** the installer supports `/VERYSILENT` (Inno Setup) and the
  app uses it for automatic updates. Before replacing files the installer asks a
  running saintclip to exit with `saintclip.exe --exit`, waits, and falls back
  to `taskkill` if needed. On an update the previous autostart state is kept
  (on stays on).
- **Start with `--tray`:** no window, only tray icon, hotkeys and capture run.
  Double-clicking the app shows the window. "Start minimized to tray" in
  Settings does the same on every start.
- **Uninstall:** removes the program, shortcuts and the autostart entry.
  `%APPDATA%\saintclip` (configuration, favorites, library, logs, thumbnails)
  and the clips and screenshots (including the default folder
  `%USERPROFILE%\Videos\saintclip`) are kept.

## Configuration

File: `%APPDATA%\saintclip\config.json`. It is created on first start with
defaults and saved on every change in the app. Missing fields are filled with
defaults, invalid values are clamped. Changes in the app take effect immediately;
after editing the file by hand, restart the app.

```json
{
  "clip_seconds": 30,
  "save_dir": "",
  "watch_dirs": ["C:\\Users\\you\\Videos\\saintclip"],
  "microphone": "default",
  "encoder": "auto",
  "quality": "medium",
  "active_profile": "custom",
  "profiles": {
    "quality": { "resolution": "source", "fps": 120, "bitrate_kbps": 24000, "encoder": "auto", "quality": "high", "buffer_mb": 256 },
    "balanced": { "resolution": "1080p", "fps": 60, "bitrate_kbps": 8000, "encoder": "auto", "quality": "medium", "buffer_mb": 256 },
    "potato": { "resolution": "720p", "fps": 30, "bitrate_kbps": 1500, "encoder": "auto", "quality": "low", "buffer_mb": 256 }
  },
  "resolution": "1080p",
  "fps": 60,
  "hotkey": "F9",
  "bitrate_kbps": 8000,
  "capture_cursor": true,
  "system_volume": 1.0,
  "microphone_volume": 1.0,
  "system_audio_enabled": true,
  "microphone_audio_enabled": true,
  "clip_sound_enabled": true,
  "clip_sound_volume": 1.0,
  "audio_bitrate_kbps": 192,
  "audio_mono": false,
  "separate_audio_tracks": false,
  "ptt_enabled": false,
  "ptt_hotkey": "V",
  "noise_suppression": false,
  "buffer_mb": 256,
  "monitor": -2,
  "toast": true,
  "toast_position": "bottom_right",
  "extra_hotkeys": [{ "key": "F10", "seconds": 60 }],
  "screenshot_hotkey": "F11",
  "long_hotkey": "F12",
  "bookmark_hotkey": "F8",
  "game_toggle_hotkey": "F7",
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
  "auto_download_updates": true,
  "auto_install_updates": true,
  "discord_presence": true,
  "voice_clip": false,
  "webcam_overlay": false,
  "webcam_device": "",
  "webcam_size": "medium",
  "webcam_corner": "bottom_left",
  "webcam_mirror": true,
  "input_overlay": false,
  "input_position": "bottom_right",
  "input_size": "medium",
  "input_keys": true,
  "input_mouse": true,
  "aspect_ratio": "monitor",
  "custom_games": []
}
```

| Field | Meaning |
|---|---|
| `clip_seconds` | Clip length of the main hotkey in seconds, 5-120. Default 30. Starts at the last keyframe before it (up to ~1 s longer). |
| `save_dir` | Capture folder. Empty = `%USERPROFILE%\Videos\saintclip`. `%VAR%` environment variables are expanded. New files go into a game subfolder. |
| `watch_dirs` | Folders shown in the gallery (default: `%USERPROFILE%\Videos\saintclip`). Subfolders down to 3 levels, 2000 entries per folder. |
| `microphone` | `"off"` = off; `"default"` = Windows default recording device; otherwise the exact device name or a partial name. |
| `encoder` | `"auto"` (hardware first, then software), `"hardware"`, `"software"`. Vendor values `"nvidia"`, `"amd"`, `"intel"` are treated like `"auto"` with a vendor filter. |
| `quality` | `"low"`, `"medium"` (Standard), `"high"`, `"ultra"` (bitrate per pixel/frame). |
| `active_profile` | `"quality"`, `"balanced"`, `"potato"` or `"custom"`. |
| `profiles` | Saved settings of the Quality, Balanced and Potato profiles. |
| `resolution` | `"source"`/`"native"`, `"4k"`/`"2160p"`, `"1440p"`, `"1080p"`, `"720p"` (or any height in p). Never upscales; even width/height. |
| `fps` | Maximum frame rate 15-144; the UI offers 30/60/120/144. |
| `hotkey` | Main clip hotkey, `"F1"`-`"F12"` or a combination with `Ctrl+`, `Alt+`, `Shift+`, `Win+`. Default `"F9"`. |
| `bitrate_kbps` | Video bitrate 500-50000 kbit/s. Default 8000. |
| `capture_cursor` | Capture the mouse cursor. |
| `system_volume`, `microphone_volume` | Mixing volume, 0.0-2.0. |
| `system_audio_enabled`, `microphone_audio_enabled`, `clip_sound_enabled`, `clip_sound_volume` | On/off and volume for the three audio sources; sound alerts inside the clip 0.0-1.0. |
| `audio_bitrate_kbps` | AAC bitrate 64-320 kbit/s, default 192. |
| `audio_mono` | Write one mono audio channel. Default false. |
| `separate_audio_tracks` | Write two AAC tracks (PC sound + microphone) into new clips. Default false. |
| `ptt_enabled`, `ptt_hotkey` | Push-to-talk for the microphone and its single key. Default off, key `"V"`. |
| `noise_suppression` | Soft gate and high-pass filter on the microphone. Default false. |
| `buffer_mb` | RAM limit of the ring buffer, 64-1024 MB, default 256. |
| `monitor` | `-2` = primary monitor (default), `-1` = all monitors side by side, `0`-`15` = single monitor. |
| `toast`, `toast_position` | Toast overlay on/off and corner: `"top_right"`, `"top_left"`, `"bottom_left"`, `"bottom_right"` (default). |
| `extra_hotkeys` | More clip hotkeys with their own length, max. 3 entries, `{ "key": "F10", "seconds": 60 }`. |
| `screenshot_hotkey`, `long_hotkey`, `bookmark_hotkey`, `game_toggle_hotkey` | Defaults `"F11"`, `"F12"`, `"F8"`, `"F7"`. |
| `game_mode` | `"always"` (default), `"games"` (only in games), `"toggle"` (hotkey on/off). |
| `app_volumes` | Volume per app for the clip mix, max. 16 entries, `{ "name": "Discord.exe", "volume": 0.7 }`, 0.0-2.0. |
| `clips_enabled` | Capture clips on/off. Default true. |
| `game_detection` | Game detection on/off. Default true. |
| `audio_mode` | `"all"` (all PC audio, default) or `"apps"` (specific apps, uses `app_volumes`). |
| `storage_limit_gb` | Storage limit in GB, 0 = no limit (default). UI slider 1-500 GB. |
| `only_delete_long` | When the limit is exceeded, only delete long recordings (`saintclip_long_`). |
| `use_recycle_bin` | Delete clips to the recycle bin. Default true. |
| `sound_alerts` | Quiet sound on clip, bookmark and screenshot. Default false. |
| `start_minimized` | Start minimized to the tray. Default false. |
| `auto_download_updates`, `auto_install_updates` | Update switches. Default true. |
| `discord_presence` | Discord Rich Presence through the local Discord pipe. Default true. |
| `voice_clip` | Voice clipping with offline Windows speech recognition. Default false. |
| `webcam_overlay`, `webcam_device`, `webcam_size`, `webcam_corner`, `webcam_mirror` | Webcam overlay: on/off (default false), device name (empty = first camera), size `"small"`/`"medium"`/`"large"`, corner, mirror (default true). |
| `input_overlay`, `input_position`, `input_size`, `input_keys`, `input_mouse` | Keyboard/mouse overlay: on/off (default false), position, size, show keys, show mouse clicks (both true when on). |
| `aspect_ratio` | `"monitor"` (default), `"16:9"`, `"16:10"`, `"4:3"` (center crop). |
| `custom_games` | Per-game overrides: `{ "name": "cs2.exe", "mode": "clips" \| "session" \| "off", "quality": "default" \| "low" \| "standard" \| "high" \| "ultra", "path": "" }`. |

Other files in the same folder: `saintclip.log` (rotated to `saintclip.log.old`
above 1 MB), `favorites.json`, `library.json` (v1: albums, clip tags, imported
clip paths and sizes, no-audio flags and session ids; broken or missing file ->
empty library + WARN, never blocks the start), `crashes\` and `thumbs\` (cached
clip thumbnails). Downloaded installers go to
`%LOCALAPPDATA%\saintclip\updates`.

## Project structure

```
src/
  main.rs       entry: console/log, DPI, configuration, start UI, --exit, --tray
  config.rs     load/save config.json, resolution, bitrate, hotkey parsing, retention/buffer, presets, game rules, game folders
  capture.rs    WGC capture (monitor selection, all monitors, window fallback), D3D11 video processor, frame repeat
  capture/      submodules: frame source, frame helpers, readback, fallback, screenshot, statistics
  audio.rs      WASAPI loopback + microphone, device/app list, per-app volume, mixer, VolumeControl
  audio_fx.rs   mono mix, push-to-talk gate, microphone noise filter
  encoder.rs    Media Foundation: video MFT selection (QSV/NVENC/AMF/software), H.264, AAC, worker threads
  buffer.rs     ring buffer for encoded packets, clip range from keyframe, live limits
  mp4.rs        ISO-BMFF muxer (ftyp/mdat/moov, avcC, esds, stts/stss/stsc/stsz/stco)
  clip.rs       assemble clips and write them atomically (clip and long recording names)
  editor.rs     clip editor: trim plan, MP4 remux, re-encode, text/stickers, export check
  webcam.rs     webcam capture and NV12 overlay
  input.rs      keyboard/mouse click overlay
  voice.rs      offline voice clipping (Windows speech recognition)
  autotag.rs    automatic tags (game name, chess.com)
  autotune.rs   hardware detection and profile recommendation ("Auto-tune for this PC")
  update.rs     GitHub Releases update check, download, digest check, installer start
  discord.rs    Discord Rich Presence over the local Discord IPC pipe
  storage.rs    folder size, drive space, storage limit, recycle bin delete
  thumbs.rs     thumbnail cache (%APPDATA%\saintclip\thumbs), NV12 thumbnail
  engine.rs     wire pipelines, live restart, save/shot/long/bookmark, game detection and rules, status
  player.rs     in-app player (Media Foundation hardware decode, audio via waveOut)
  player/       submodules: audio tracks, media reader, seek, wave output, session, worker
  game.rs       game detection (process snapshot, fullscreen window, known games) and display names
  screenshot.rs PNG/JPEG writing (WIC) and NV12 to BGRA
  favorites.rs  favorites list (favorites.json)
  library.rs    library.json (v1): albums, tags, imported clips; import helpers (supported formats, recursive scan, duplicate/conflict names, Medal game tags)
  autostart.rs  start with Windows (HKCU Run entry)
  gallery.rs    clip list (MP4/PNG), sorting, duration from MP4 (mvhd), date/duration formatting, session grouping
  theme.rs      detect Windows theme, colors, DWM title bar
  toast.rs      overlay toast (own popup window, GDI, 2 s, topmost)
  tray.rs       tray icon (monochrome, drawn at runtime), context menu
  ui/
    mod.rs      app state, events, hit tests, popups, hotkeys, player view, editor view, window, timer, fullscreen
    layout.rs   layout of main, settings, player and editor views (logical pixels, DPI scaling)
    draw.rs     Direct2D/DirectWrite renderer, gallery thumbnails, player bitmap, editor preview
  log.rs        log file + console
  crash.rs      crash diagnostics and minidumps
  util.rs       UTC timestamps and file names
build.rs        icon/version info in the EXE (Windows host only)
assets/saintclip.ico   monochrome icon
installer/saintclip.iss Inno Setup script
scripts/build-installer.ps1  build EXE + installer
```

## Checked in the cloud (Linux)

1. `cargo xwin check --target x86_64-pc-windows-msvc` - compiles without errors or warnings.
2. `cargo xwin build --release --target x86_64-pc-windows-msvc` - release EXE built: `saintclip.exe` (PE32+ GUI, x86-64).
3. Unit tests of the platform-independent modules (config, presets, game rules, retention/buffer, clip names, thumbnails, storage helpers, duration parsing, sorting, autotune, favorites, game names, NV12 to BGRA, library albums/tags/import helpers, editor trim/export checks, voice phrases, Discord payloads, update logic) were type-checked with `cargo xwin check --tests`; the Windows test binary cannot run on Linux.

Not executed (Windows runtime): Direct2D drawing, theme switch, mouse/keyboard hit tests, popups, hotkey input, folder dialog, thumbnails, toast, WGC with monitor selection and "all monitors", Media Foundation encoders and decoders, WASAPI, webcam capture, speech recognition, tray, live restarts, game detection, screenshot PNG, long recording, editor export, update install, recycle bin.

## To test on the Windows PC (lus)

- [ ] Start: window draws correctly (dark and light), texts readable, title bar tinted; theme changes live while running.
- [ ] Window: maximize button, double-click title bar, resize from edges; F11 toggles fullscreen, Esc leaves fullscreen; close hides to tray.
- [ ] Layout at 100 %, 125 %, 150 % DPI and 1280x720, 1920x1080, maximized: sidebar, recorder panel, gallery cards, settings (including scrolling settings sidebar and content), player and editor; Search Settings filters the page list.
- [ ] Second start brings the window to front, no second tray icon; tray menu (Save clip, Show window, Open clips folder, Settings, Exit) and tooltip.
- [ ] Hotkeys: F9 (30 s), F10 (60 s), F11 screenshot, F12 long recording, F8 bookmark, F7 toggle, push-to-talk V; change hotkeys in Settings -> Capture Hotkeys (conflict message, Esc cancels/clears).
- [ ] Recorder panel: status texts (hotkey and clip length), mic level, quick buttons Long/Shot, main hotkey saves a clip, no Save clip button; "Capture clips" off disables saving with a hint.
- [ ] Quality: profiles Quality/Balanced/Potato/Custom, Auto-tune for this PC, resolution Native/4K/1440p/1080p/720p, FPS 30/60/120/144 with greyed-out reasons, bitrate slider, encoder GPU/CPU, audio bitrate; changes apply without restart.
- [ ] Encoder: log shows QSV / NVENC / AMF when available and software fallback; 4K/144 fps only selectable when the encoder and monitor support it.
- [ ] Audio: Recording Audio page, All apps / Specific apps, Game Audio / Microphone / saintclip Sound rows, per-app volumes, mic device and Mic test; Audio extras Mono, Push to talk, Noise suppression; Voice clipping toggle, language, phrases and status (off by default).
- [ ] Separate audio tracks: on/off while running keeps audio in the first clip; clips have two AAC tracks; player shows Audio: Game / Audio: Microphone switch and keeps position while switching; silent microphone gets a silent track and message; no-audio chip for silent clips.
- [ ] Editor: open video from player/card, trim via In/Out handles (drag and arrow keys), Remux on a keyframe start, re-encode for non-keyframe start or text/sticker/speed, slow motion 0.5x/0.25x, text size/color and Clear, stickers, preview loop, export check, output saved next to source with `_trim`; both audio tracks kept; sessions cannot be trimmed.
- [ ] Overlays: webcam (device, size, corner, mirror, only while capture active); input overlay (position, size, keys, mouse clicks, nothing stored).
- [ ] Game folders and tags: save in a game (e.g. Valorant) -> `<Save folder>/Valorant/...`, tag `Valorant`; unknown game -> `Other Games` with cleaned title-case name; browser title with chess.com -> tag `chess.com`; game name cleaning for `VALORANT-Win64-Shipping`, `cs2`, `FortniteClient-Win64-Shipping`, `GTA5`; folder fallback message in the message line and log.
- [ ] Long recording: F12 start/stop, file `saintclip_long_...mp4`, bookmarks in `<Name>.bookmarks.txt`; per-game Session mode groups parts into one `Session · N parts` card.
- [ ] Custom game settings: add from .exe file, modes Clips / Session / Off, quality, remove entry; verify status and recording when the game starts and ends.
- [ ] Library: Favorites, albums (create, rename, delete; clips stay), tags (edit, suggestions, filters, AND), search, filters, sort, three-dot and right-click menu, multi-select (checkbox, Ctrl+click, Ctrl+A, selection bar, keyboard), copy path, copy clip/screenshot to the clipboard, rename keeps extension and moves metadata, delete uses recycle bin.
- [ ] Delete confirmation: Delete in the card menu or selection bar opens the dialog with Cancel and Delete; Esc cancels; the file is only deleted after Delete.
- [ ] Import: Import clips (multiple files), drag & drop files/folders (recursive), skipped files reported, conflict names `name (2).mp4`, duplicates skipped, progress with Cancel, thumbnails appear one after another; inside an album view imports land in that album.
- [ ] Medal import: `Import from Medal` reads `%USERPROFILE%\Videos\Medal` recursively, folder/file game names become lowercase tags, missing Medal folder shows a clear message.
- [ ] Library folders: watched folders add/remove (files stay), "Save clips to:" target and fallback message; files missing from disk disappear from the library on rescan; corrupt/missing `library.json` logs WARN and starts empty.
- [ ] Player: open video, Play/Pause, Space, -5 s / +5 s, Left/Right, timeline seek, sound on/off, star, Edit, Open folder, fullscreen, Delete, Back/Esc; photo view with prev/next; no decoder left after closing; CPU back to idle.
- [ ] Settings -> PC Storage: change folder, folder size and free space, limit deletes oldest files after saving, only long recordings, recycle bin.
- [ ] Settings -> Overlay: toast on/off and 4 corners, visible above fullscreen game; short-clip toast shows the reason (e.g. buffer still filling).
- [ ] Settings -> General: Discord presence switch and status (connected / not running / off), Save/Load settings, Start with Windows, Start minimized to tray.
- [ ] Settings -> Advanced: buffer size, RAM estimate, Open logs folder, Copy log; Help / Feedback: Report a bug opens mail to renderdrx@gmail.com, Open logs.
- [ ] Updates: Check for updates, status lines, Download update / Install update buttons when automatic switches are off; auto install waits for idle (no long recording, player closed); installer runs silently and restarts (tray if it was hidden), autostart stays as before.
- [ ] Installer: per-user install, Start menu entry, desktop shortcut task, silent install `/VERYSILENT`; uninstall removes program, shortcuts and autostart, keeps settings and clips.
- [ ] Persistence: settings survive a restart in `config.json`; an old `config.json` without new fields is extended without overwriting values; favorites, albums, tags and session ids survive a restart in `favorites.json` and `library.json`.
- [ ] Fullscreen game: capture keeps running, Alt+Tab does not kill it, log for black frames / window fallback, toast above the game.
- [ ] Idle RAM/CPU/GPU usage with default settings, during a 120 s / 1024 MB buffer and during a long recording.
- [ ] Exe icon in Explorer (native Windows build with `rc.exe` only).

## Known limits (v0.1.5)

- No window/screen picker, only whole monitors; a monitor resolution change at runtime is not detected automatically (the video pipeline restarts on a settings change, auto-tune or game scene change).
- saintclip uploads nothing and needs no account. The only network requests are the update check against the GitHub Releases API and the installer download from GitHub Releases (`renderdrx-cmd/saintclip`); no other server is contacted. Discord Rich Presence uses the local Discord pipe only.
- Hardware encoders run via Media Foundation; if a vendor MFT rejects input or fails, the next hardware encoder or the software fallback is used (check the log).
- Imported, trimmed and older videos without a cached thumbnail use the Windows
  shell thumbnail while the card is visible; without a codec/provider the card
  shows a "No preview" placeholder.
- Game detection is a heuristic (known process names or a fullscreen window of another process); borderless windowed games are recognized by process name.
- Per-app volume uses Windows process loopback (Windows 10 2004 or newer) and starts one capture thread per active audio app only when app values are set.
- A long recording writes its encoded packets into a spool file on disk while it runs and builds the MP4 from that file when it stops; RAM use stays flat. If the spool file cannot be written (for example disk full), the recording stops with a message.
- Voice clipping needs a Windows speech language pack (English preferred, then German) and fixed command phrases only; no free dictation. It pauses while the player/editor is open and during a long recording.
- Editor trim is not available for multi-part sessions or photo cards. Re-encode uses the hardware encoder with software fallback.
