# saintclip

Leichtgewichtige Clipping-Software für Windows: wie Medal/ShadowPlay, aber für schwache PCs.
Eine einzelne EXE, kein Electron, keine Webview, kein Login, keine Cloud, keine Telemetrie, keine Netzwerkfunktionen.

**Status:** v0.1.0 (Stück 2: Oberfläche, Galerie, Live-Einstellungen, Auto-Setup, Toast). Der Code ist für Windows geschrieben und wurde unter Linux mit `cargo-xwin` für `x86_64-pc-windows-msvc` gebaut/geprüft. Die Windows-Laufzeit (Direct2D-UI, WGC, Encoder, Audio, Tray, Hotkey, Toast, Shell-Thumbnails) muss auf dem Ziel-PC getestet werden – siehe Checkliste unten.

## Oberfläche

Monochrom, grau, ruhig, eigene Zeichnung mit Direct2D/DirectWrite (keine Standard-Controls). Das Fenster folgt automatisch dem Windows-Theme (hell/dunkel, kein Toggle). Schrift: Segoe UI.

- **Dunkel:** Hintergrund `#0e0e0e`, Text `#e9e9e9`, sekundär `#8a8a8a`, gedimmt `#6f6f6f`, Linien/Flächen `#2c2c2c`.
- **Hell:** Hintergrund `#f4f4f2`, Text `#141414`, sekundär `#5f5f5f`, Linien/Flächen `#dcdcda`.
- Titelleiste wird über DWM mitgefärbt. Keine Schatten, Verläufe, bunten Badges oder bunten Icons; Akzentflächen nutzen die Textfarbe.

### Hauptansicht

- **Kopf:** Logo „saintclip", Status rechts („Läuft" mit gefülltem Punkt / „Aufnahme aus" mit leerem Punkt).
- **Clip-Button:** große Fläche „Clip speichern" mit aktuellem Hotkey rechts (Standard „F9"). Ein Klick speichert genau wie der globale Hotkey.
- **Meldungszeile:** Ergebnis des letzten Speicherns, Fehler, Ordnerwechsel, Auto-Setup-Satz oder Hotkey-Hinweis.
- **Cliplänge:** Slider 5–120 s, Standard 20 s, Wert sichtbar. Ziehen ändert die Retention des Ringpuffers sofort; gespeichert wird beim Loslassen.
- **Speicherort:** aktueller Pfad, „Ändern" öffnet den Windows-Ordnerdialog, „Ordner öffnen" öffnet den Ordner im Explorer. Neue Clips landen immer als neue `saintclip_JJJJMMTT_HHMMSS.mp4` im Ordner; kein Format-Dialog.
- **Systemton:** immer an, Slider 0–200 % (5-%-Schritte), wirkt live beim Ziehen.
- **Mikrofon:** Dropdown mit „Aus", „Standardgerät" und allen Aufnahmegeräten; eigener Slider 0–200 %, bei „Aus" deaktiviert. Gerätewechsel startet nur die Audio-Pipeline neu.
- **„PC einrichten":** erkennt CPU-Kerne, RAM, GPU/VRAM und verfügbare Hardware-Encoder, wählt Auflösung, FPS, Qualität, Encoder, Bitrate und Puffergröße und zeigt das Ergebnis in einem Satz („Quelle (2560×1440) · 60 fps · 28 Mbit/s · Hardware-Encoder (NVIDIA …) · Puffer 160 MB"). Clip-Länge, Speicherort, Audio, Hotkey, Monitor und Toast bleiben unverändert.
- **Galerie:** alle `*.mp4` im Speicherordner, neueste zuerst. Jede Zeile: Thumbnail (Windows-Shell), Dateiname, Dauer, Datum/Uhrzeit, Buttons „Play", „Im Explorer zeigen", „Löschen". Play oder Doppelklick auf die Zeile öffnet den Clip im Standard-Player. Löschen fragt in der Zeile nach („Wirklich löschen?" / „Abbrechen", 4 s Timeout). Mausrad scrollt, rechts eine dezente Scrollleiste.
- **Fußzeile:** „Beenden" und links klein „v0.1". Fenster schließen blendet nur in den Tray aus.

### Versteckter Advanced Mode

Kein sichtbarer „Erweitert"-Button. Zugang: Klick auf die kleine Versionsnummer „v0.1" unten links oder Shift+Klick auf das Logo „saintclip". Zurück genauso über „v0.1".

Enthalten:

| Einstellung | Steuerung | Wirkung |
|---|---|---|
| Auflösung | Quelle / 1440p / 1080p / 720p / 480p | Video-Pipeline neu (ohne Neustart) |
| FPS | 30 / 60 | Video-Pipeline neu |
| Bitrate | Segmente Automatisch/Manuell + Slider 1–40 Mbit/s | Video-Pipeline neu |
| Qualität | Low / Medium / High / Ultra | Video-Pipeline neu (nur bei Bitrate Automatisch) |
| Encoder | Auto / Hardware / Software | Video-Pipeline neu |
| Hotkey | Klick auf das Feld, dann Tastenkombination drücken; Esc bricht ab | sofort global neu registriert |
| Monitor | Dropdown mit allen Monitoren („Monitor 1 · 1920×1080 · primär") | Video-Pipeline neu |
| Audio-Bitrate | Slider 64–320 kbit/s | Audio-Pipeline + AAC-Encoder neu |
| Puffergröße | Slider 64–1024 MB in 16er-Schritten | Ringpuffer-Limits sofort |
| Hinweis beim Speichern | Toast Ein / Aus | sofort |
| Mauszeiger aufnehmen | Ein / Aus | Video-Pipeline neu |
| Start with Windows | Ein / Aus | setzt/löscht `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\saintclip` (`"…\saintclip.exe" --tray`) |

Alle Regler wirken ohne Programmneustart. Es gibt daher keinen „Neustart nötig"-Hinweis; beim Ziehen von Bitrate, Audio-Bitrate und Puffer wird die Engine erst beim Loslassen benachrichtigt, damit nicht pro Pixel eine Pipeline neu startet. Cliplänge, Systemton und Mikrofonlautstärke gehen live an die Engine.

**Hotkey-Format:** F1–F12 auch ohne Modifikatoren; Buchstaben, Ziffern und andere Tasten nur mit Ctrl/Alt/Shift/Win, z. B. „Ctrl+Shift+F9", „Alt+F10". Während der Eingabe ist der alte Hotkey kurz abgemeldet; Esc, Klick daneben oder Fokusverlust stellen ihn wieder her. Ist die Kombination belegt, erscheint ein Hinweis und der alte Hotkey bleibt aktiv.

### Overlay-Toast

Wenn ein Clip gespeichert wurde (Hotkey oder Button), erscheint etwa 2 s lang unten rechts ein kleines dunkles Kästchen (`#181818`, Rahmen `#2c2c2c`, Text „Clip gespeichert", unabhängig vom Theme). Eigenes Popup-Fenster ohne Aktivierung und ohne Fokusklau, klickdurchlässig, oberste Ebene. Abschaltbar unter „Hinweis beim Speichern" im Advanced Mode (`toast` in der Konfiguration).

## Funktionen im Hintergrund

- **Bildschirmaufnahme:** Windows Graphics Capture (WGC) auf dem gewählten Monitor (Standard: primär). Frames kommen als D3D11-Texturen (BGRA) und werden per D3D11-Videoprozessor auf die Zielauflösung skaliert und nach NV12 gewandelt.
- **Laufende Kodierung:** Media Foundation H.264. Encoder-Auswahl `auto`/`hardware` probiert NVENC, AMD AMF, Intel Quick Sync und fällt sonst auf den Software-H.264-Encoder zurück; `software` nutzt nur Software. Hardware-MFTs werden asynchron eventbasiert angesteuert.
- **Ringpuffer im RAM:** Fertig kodierte H.264-Pakete und AAC-Frames mit Zeitstempel. Standard: letzte 20 s + Reserve. Beim Speichern wird nichts nachkodiert; die passenden Pakete gehen direkt in eine MP4 (eigener ISO-BMFF-Muxer in `src/mp4.rs`). Die Puffergröße begrenzt den RAM (aufgeteilt 4/5 Video, 1/5 Audio); reicht sie nicht für Clip-Länge + Reserve bei der aktuellen Bitrate, werden Clips kürzer statt RAM zu sprengen.
- **Audio:** WASAPI-Loopback des Standard-Wiedergabegeräts (Systemton, immer aktiv) und optional ein Mikrofon. Beide werden auf 48 kHz/Stereo gebracht, mit ihren Lautstärken gemischt und als AAC-LC mit der eingestellten Audio-Bitrate (Standard 192 kbit/s) gemuxt. Bei Stille erzeugt der Loopback-Thread Silence-Blöcke.
- **Cliplänge live:** Video- und Audio-Retention werden im laufenden Ringpuffer geändert und ältere Pakete sofort verworfen. Der Clip beginnt am letzten Keyframe vor „jetzt minus Clip-Länge" und kann daher bis etwa 1 s länger sein.
- **Live-Neustart:** Auflösung, FPS, Encoder, Qualität, Bitrate, Mauszeiger und Monitor stoppen und starten nur die Video-Pipeline (Capture + Encoder); Mikrofon und Audio-Bitrate nur die Audio-Pipeline (WASAPI + AAC). Verspätete Events alter Pipelines werden über einen Generation-Zähler verworfen. Der Ringpuffer startet nach einem Pipeline-Neustart neu; bis zum nächsten Keyframe kann der erste Clip danach kürzer sein.
- **Stiller Desktop:** WGC liefert nur Frames bei Änderung. Der Capture-Thread wiederholt den letzten Frame im Ziel-FPS-Takt, damit der Videoring nicht veraltet.
- **Speichern:** `saintclip_JJJJMMTT_HHMMSS.mp4` (UTC) in den Zielordner (Standard `%USERPROFILE%\Videos\saintclip`), atomar über `.part`. In Konsole und Logdatei erscheint `gespeichert: <Pfad> (...)`.

## Bauen (auf Windows)

Voraussetzungen:

- Windows 10 (Version 1903 oder neuer, für WGC) oder Windows 11, x64
- Rust (stable) mit Target `x86_64-pc-windows-msvc`
- MSVC Build Tools (Linker `link.exe`, `rc.exe` für das Exe-Icon)

```powershell
cargo build --release
```

Ergebnis: `target\release\saintclip.exe`. Die EXE ist eigenständig (nur Windows-System-DLLs, keine weiteren Dateien nötig).

Hinweis: `build.rs` bettet das Icon unter `assets/saintclip.ico` (monochrom) nur dann in die EXE ein, wenn der Build auf Windows läuft. Bei Cross-Builds wird dieser Schritt übersprungen; Tray- und Fenstericon werden zur Laufzeit gezeichnet.

## Installer und Autostart

Werkzeug: **Inno Setup 6** (oder 7). Installation auf dem PC per winget:

```powershell
winget install --id JRSoftware.InnoSetup -e -s winget --scope user
```

Installer bauen (baut zuerst `saintclip.exe` im Release-Modus, Version aus `Cargo.toml`):

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
```

Ergebnis: `dist\saintclip-0.1.0-setup.exe`. Mit `-SkipBuild` wird das vorhandene `target\release\saintclip.exe` eingepackt.

- **Ort:** Per-User-Installation ohne Admin nach `%LOCALAPPDATA%\Programs\saintclip`.
- **Verknüpfungen:** Startmenü-Eintrag `saintclip` (mit Icon, dadurch in der Windows-Suche), Desktop-Verknüpfung optional.
- **Startverhalten:** Checkbox „Beim Windows-Start im Tray starten“ (standardmäßig an) schreibt `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\saintclip` mit `"<Pfad>\saintclip.exe" --tray`. Kein Dienst, keine Admin-Rechte. Schalter „Start with Windows“ im Advanced Mode ändert denselben Eintrag.
- **Start mit `--tray`:** kein Fenster, nur Tray-Icon, Hotkey und Aufnahme laufen. Doppelklick auf die App zeigt das Fenster.
- **Einzelinstanz:** Ein zweiter Start erzeugt kein zweites Tray-Icon und keine zweite Aufnahme; er holt das Fenster der laufenden Instanz nach vorn (bei `--tray` beendet er sich still).
- **Deinstallieren:** entfernt Programm, Verknüpfungen und Autostart-Eintrag aus „Apps & Features“. `%APPDATA%\saintclip\config.json` und die Clips in `%USERPROFILE%\Videos\saintclip` bleiben erhalten.

### Cross-Check unter Linux (ohne Windows)

```bash
cargo install cargo-xwin --locked
cargo xwin check --target x86_64-pc-windows-msvc
cargo xwin build --release --target x86_64-pc-windows-msvc
```

Der Cross-Build verlinkt mit `lld-link` und der Windows-SDK/CRT von xwin.

## Konfiguration

Datei: `%APPDATA%\saintclip\config.json`. Sie wird beim ersten Start mit Standardwerten angelegt und bei jeder Änderung in der App sofort gespeichert. Fehlende Felder werden mit Standardwerten ergänzt, ungültige Werte auf gültige Bereiche gesetzt. **Änderungen in der App wirken sofort.** Wird die Datei von Hand bearbeitet, ist ein Neustart nötig (die App schreibt ihren Stand beim nächsten Ändern sonst wieder darüber).

```json
{
  "clip_seconds": 20,
  "save_dir": "",
  "microphone": "",
  "encoder": "auto",
  "quality": "high",
  "resolution": "720p",
  "fps": 30,
  "hotkey": "F9",
  "bitrate_mbps": null,
  "capture_cursor": true,
  "system_volume": 1.0,
  "microphone_volume": 1.0,
  "audio_bitrate_kbps": 192,
  "buffer_mb": 256,
  "monitor": 0,
  "toast": true
}
```

| Feld | Bedeutung |
|---|---|
| `clip_seconds` | Clip-Länge in Sekunden, 5–120. Standard 20. Beginnt am letzten Keyframe davor (bis ~1 s länger). |
| `save_dir` | Zielordner. Leer = `%USERPROFILE%\Videos\saintclip`. `%VAR%`-Umgebungsvariablen werden ersetzt. |
| `microphone` | `""` oder `"off"` = aus; `"default"` = Standard-Aufnahmegerät; sonst exakter Gerätename (Dropdown) bzw. Teilname aus älteren Konfigurationen. |
| `encoder` | `"auto"` = Hardware versuchen, sonst Software; `"hardware"` = nur Hardware-Kandidaten (mit Software-Fallback im Encoder-Worker); `"software"` = nur Software-H.264. Alte Werte `"nvidia"`, `"amd"`, `"intel"` werden toleriert und wie `"auto"` behandelt. |
| `quality` | `"low"`, `"medium"`, `"high"`, `"ultra"` (Bitrate pro Pixel/Bild; wirkt nur bei `bitrate_mbps: null`). |
| `resolution` | `"source"`, `"1440p"`, `"1080p"`, `"720p"`, `"480p"` (auch andere Werte wie `"360p"` möglich). Nie hochskaliert, Breite/Höhe gerade. |
| `fps` | Maximale Bildrate 15–60; UI bietet 30/60. |
| `hotkey` | `"F1"`–`"F12"` oder Kombination mit `Ctrl+`, `Alt+`, `Shift+`, `Win+`, z. B. `"Ctrl+Shift+F9"`. Standard `"F9"`. |
| `bitrate_mbps` | `null` = automatisch aus Qualität; sonst feste Bitrate 1–40 Mbit/s. |
| `capture_cursor` | Mauszeiger mit aufnehmen. |
| `system_volume`, `microphone_volume` | Lautstärke beim Mischen, 0.0–2.0. |
| `audio_bitrate_kbps` | AAC-Bitrate 64–320 kbit/s, Standard 192. |
| `buffer_mb` | RAM-Limit des Ringpuffers, 64–1024 MB, Standard 256 (4/5 Video, 1/5 Audio). |
| `monitor` | Index des aufzunehmenden Monitors, 0–15; 0 = erster Monitor (meist primär). |
| `toast` | „Clip gespeichert"-Overlay an/aus. |

Weitere Dateien im selben Ordner: `saintclip.log` (wird ab 1 MB nach `saintclip.log.old` rotiert).

## Projektstruktur

```
src/
  main.rs      Einstieg: Konsole/Log, DPI, Konfiguration, UI starten
  config.rs    config.json laden/speichern, Auflösung, Bitrate, Hotkey-Parsing, Retention/Puffer
  capture.rs   WGC-Monitoraufnahme (Monitorauswahl), D3D11-Videoprozessor, Frame-Wiederholung
  audio.rs     WASAPI-Loopback + Mikrofon, Geräteliste, Formatwandlung, Mixer, VolumeControl
  encoder.rs   Media Foundation: Video-MFT-Auswahl, H.264, AAC, Worker-Threads, Generationen
  buffer.rs    Ringpuffer für kodierte Pakete, Clip-Bereich ab Keyframe, Live-Limits
  mp4.rs       ISO-BMFF-Muxer (ftyp/mdat/moov, avcC, esds, stts/stss/stsc/stsz/stco)
  clip.rs      Clip zusammensetzen und atomar speichern
  engine.rs    Threads/Pipelines verdrahten, Live-Neustart, Save-Event, Status
  autotune.rs  Hardware-Erkennung und Empfehlungsregeln („PC einrichten")
  gallery.rs   Clipliste, Dauer aus MP4 (mvhd), Datum/Dauer formatieren
  theme.rs     Windows-Theme erkennen, Farben, DWM-Titelleiste
  toast.rs     Overlay-Toast (eigenes Popup-Fenster, GDI, 2 s)
  tray.rs      Tray-Icon (monochrom, zur Laufzeit gezeichnet), Kontextmenü
  ui/
    mod.rs     App-Zustand, Events, Hit-Tests, Popups, Hotkey-Eingabe, Fenster, Timer
    layout.rs  Layout der Haupt- und Advanced-Ansicht (logische Pixel, DPI-Skalierung)
    draw.rs    Direct2D/DirectWrite-Renderer, Galerie-Thumbnails (Shell + WIC)
  log.rs       Logdatei + Konsole
  util.rs      UTC-Zeitstempel und Dateinamen
build.rs       Icon/Versionsinfo in die EXE (nur Windows-Host)
assets/saintclip.ico   monochromes Icon (Ring/Punkt auf dunklem Grund)
```

## Geprüft (in der Cloud unter Linux)

1. `cargo xwin check --target x86_64-pc-windows-msvc` – kompiliert ohne Fehler und ohne Warnungen.
2. `cargo xwin build --release --target x86_64-pc-windows-msvc` – Release-EXE gebaut: `saintclip.exe` (PE32+ GUI, x86-64), ca. 561 KB.
3. Unit-Tests der plattformunabhängigen Module in einem Linux-Testharness (`config`, `buffer`, `mp4`, `clip`, `util`, `gallery`, `autotune`): 30 Tests grün – u. a. neue Tests für Hotkey-Kombinationen, Sanitize der neuen Felder, Retention-/Puffer-Limits live, Dauer-Parsing aus generierter MP4, Autotune-Regeln für starke/mittlere/schwache/Software-PCs.
4. Muxer mit **echten** H.264- und AAC-Daten (bereits in Stück 1): 5 s 1280×720, 30 fps, H.264 High Profile (libx264), AAC-LC 48 kHz Stereo. Die mit `saintclip` gebaute MP4 wurde von FFmpeg fehlerfrei dekodiert; alle Videoframes waren bitidentisch. Das prüft Muxer und Bitstrom-Normalisierung, nicht die Windows-Encoder.

Nicht ausgeführt (Windows-Laufzeit): Direct2D-Zeichnung, Theme-Umschaltung, Maus-/Tastatur-Hit-Tests, Popups, Hotkey-Eingabe, Ordnerdialog, Shell-Thumbnails, Toast-Fenster, WGC mit Monitorauswahl, Media-Foundation-Encoder, WASAPI, Tray, Live-Neustarts.

## Noch auf dem Windows-PC (lus) zu testen

- [ ] Start der EXE, Fenster zeichnet korrekt (Dark und Light), Schrift/Texte lesbar, Titelleiste passend; Theme live umschalten bei laufender App
- [ ] DPI-Skalierung 100 %, 125 %, 150 %: Layout, Slider, Popups, Galerie; kleines Display (Fensterhöhe wird begrenzt, Galerie scrollt)
- [ ] Großer Clip-Button und globaler Hotkey F9 (auch in Spielen); Status wechselt „Läuft" / „Aufnahme aus"; Fehlerfälle (z. B. Encoder nicht verfügbar) in der Meldungszeile
- [ ] Cliplänge-Slider 5–120 s live: Wert ändert sich, nächster Clip nutzt neue Länge, kein Neustart, kein Absturz beim Ziehen und Loslassen außerhalb des Fensters
- [ ] Speicherort: „Ändern" (Ordnerdialog, Abbrechen, leerer/ungültiger Ordner), Pfadanzeige, „Ordner öffnen", neue Clips landen sofort im neuen Ordner; Umlaute/Leerzeichen im Pfad
- [ ] Galerie: Thumbnails (auch nach Neustart), Dauer, Datum/Uhrzeit, Play und Doppelklick öffnen Standard-Player, „Im Explorer zeigen", Löschen mit Bestätigung/Abbrechen/Timeout, Scrollen mit Mausrad, leere Galerie, viele Clips (> 10), defekte/MP4 ohne Thumbnail zeigt „MP4"-Platzhalter
- [ ] Mikrofon-Dropdown: Geräte werden gelistet („Aus", „Standardgerät", USB/Headset), Wechsel ohne Neustart, „Aus" deaktiviert Regler; Mikrofon- und Systemton-Lautstärke live (0–200 %, 5-%-Schritte), Systemton immer hörbar, Audio im Clip korrekt gemischt
- [ ] „PC einrichten": Ausgabe-Satz passt zu den erkannten Werten, Einstellungen landen in `config.json`, Aufnahme läuft danach ohne Neustart mit neuem Encoder/neuer Auflösung; auf schwachem PC Software-Encoder prüfen (Log)
- [ ] Advanced Mode: Klick auf „v0.1" und Shift+Klick aufs Logo; alle Segmente/Slider; Auflösung, FPS, Bitrate (Auto → Manuell per Klick), Qualität, Encoder, Hotkey, Monitor, Audio-Bitrate, Puffergröße, Toast, Mauszeiger jeweils live
- [ ] Hotkey-Eingabe: F9, Ctrl+Shift+F9, Esc/Abbruch, bereits belegte Kombination, danach alten Hotkey wieder aktiv; während der Eingabe ist der Hotkey abgemeldet
- [ ] Monitor-Dropdown auf Multimonitor: Auswahl, Aufnahme des richtigen Monitors, primärer Marker; Verhalten, wenn ein Monitor getrennt wird
- [ ] Toast: erscheint ~2 s unten rechts, ohne Fokus zu klauen (auch über Spielen/Vollbild), verschwindet; im Advanced Mode abschaltbar; nach Neustart weiter aus
- [ ] Persistenz: alle Einstellungen in `config.json`, nach „Beenden" und Neustart erhalten; Konfiguration aus Stück 1 ohne neue Felder wird ergänzt
- [ ] „Beenden" aus Hauptfenster und Tray, X blendet nur in Tray aus, Tray-Icon monochrom, Tray-Menü (Anzeigen, Clip speichern, Ordner öffnen, Konfiguration bearbeiten), Tooltip mit Hotkey
- [ ] Encoder-Auswahl im Log prüfen (Hardware vs. Software); Hardware-Encoder-Pfad ist weiterhin ungetestet
- [ ] Speicherbedarf im Leerlauf und bei 120 s/1024 MB Puffer, CPU-/GPU-Last; Verhalten bei Puffer kleiner als Cliplänge (Clip wird kürzer)
- [ ] Verhalten bei Monitorauflösungs-/DPI-Wechsel, Sperrbildschirm, GPU-Treiber-Neustart (nicht abgefangen; ggf. Einstellung ändern oder neu starten)
- [ ] Exe-Icon im Explorer (nur bei nativem Windows-Build mit `rc.exe`)

## Bekannte Grenzen (v0.1)

- Keine Bildschirm-/Fensterauswahl, nur ganze Monitore; Monitorauflösungswechsel zur Laufzeit wird nicht automatisch erkannt (Video-Pipeline startet bei einer Einstellungsänderung oder Auto-Setup neu).
- Kein Ton-Alarm, keine Vorschau, keine Cloud, kein Upload, kein Login, keine Telemetrie.
- Hardware-Encoder laufen über Media Foundation; lehnt ein Hersteller-MFT System-Speicher-Eingabe ab, greift der Software-Fallback (Log prüfen).
- Thumbnails kommen von der Windows-Shell; fehlt ein Codec/Thumbnail-Provider, zeigt die Zeile „MP4".
- Keine Code-Signatur; Windows SmartScreen kann beim ersten Start warnen.
