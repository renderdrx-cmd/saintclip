# saintclip

Leichtgewichtige Clipping-Software für Windows: wie Medal/ShadowPlay, aber für schwache PCs.
Eine einzelne EXE, kein Electron, keine Webview, kein Login, keine Cloud, keine Telemetrie, keine Netzwerkfunktionen.

**Status:** v0.1.0 (Teil A: In-App-Player, Settings-Menü, Toast-Position, Mikrofon-Default, Monitorwahl inkl. „Alle Monitore nebeneinander", Hotkey im Menü, Fullscreen-/Schwarz-Erkennung. Teil B: mehrere Clip-Hotkeys mit eigenen Längen, Screenshot-, Long-Recording- und Bookmark-Hotkey, Spiel-Erkennung, Lautstärke pro App, Galerie-Favoriten und Sortieren). Der Code ist für Windows geschrieben und wurde unter Linux mit `cargo-xwin` für `x86_64-pc-windows-msvc` gebaut/geprüft. Die Windows-Laufzeit (Direct2D-UI, WGC, Encoder, Audio, Tray, Hotkeys, Toast, Player/Media Foundation, Shell-Thumbnails) muss auf dem Ziel-PC getestet werden – siehe Checkliste unten.

## Oberfläche

Monochrom, grau, ruhig, eigene Zeichnung mit Direct2D/DirectWrite (keine Standard-Controls). Das Fenster folgt automatisch dem Windows-Theme (hell/dunkel, kein Toggle). Schrift: Segoe UI.

- **Dunkel:** Hintergrund `#0e0e0e`, Text `#e9e9e9`, sekundär `#8a8a8a`, gedimmt `#6f6f6f`, Linien/Flächen `#2c2c2c`.
- **Hell:** Hintergrund `#f4f4f2`, Text `#141414`, sekundär `#5f5f5f`, Linien/Flächen `#dcdcda`.
- Titelleiste wird über DWM mitgefärbt. Keine Schatten, Verläufe, bunten Badges oder bunten Icons; Akzentflächen nutzen die Textfarbe.

### Hauptansicht

- **Kopf:** Logo „saintclip", Status rechts („Läuft" mit gefülltem Punkt / „Aufnahme aus" mit leerem Punkt / „Pausiert" bei pausierter Spiel-Erkennung). Ganz rechts oben drei Punkte öffnen das Settings-Menü.
- **Clip-Button:** große Fläche „Clip speichern" mit aktuellem Hotkey rechts (Standard „F9" = 30 s). Ein Klick speichert genau wie der globale Hotkey.
- **Meldungszeile:** Ergebnis des letzten Speicherns, Fehler, Ordnerwechsel, Auto-Setup-Satz oder Hotkey-Hinweis.
- **Cliplänge:** Slider 5–120 s, Standard 30 s, Wert sichtbar. Das ist die Standard-Länge für den Haupt-Hotkey. Ziehen ändert die Retention des Ringpuffers sofort; gespeichert wird beim Loslassen.
- **Speicherort:** aktueller Pfad, „Ändern" öffnet den Windows-Ordnerdialog, „Ordner öffnen" öffnet den Ordner im Explorer. Neue Clips landen immer als neue `saintclip_JJJJMMTT_HHMMSS.mp4` (bzw. `.png` für Screenshots) im Ordner; kein Format-Dialog.
- **Systemton:** immer an, Slider 0–200 % (5-%-Schritte), wirkt live beim Ziehen.
- **Mikrofon:** Dropdown mit „Aus", „Standardgerät" (Standard, Windows-Standardgerät) und allen Aufnahmegeräten; eigener Slider 0–200 %, bei „Aus" deaktiviert. Gerätewechsel startet nur die Audio-Pipeline neu.
- **„PC einrichten":** bleibt prominent und sichtbar (nicht im Menü). Erkennt CPU-Kerne, RAM, GPU/VRAM und verfügbare Hardware-Encoder, wählt Auflösung, FPS, Qualität, Encoder, Bitrate und Puffergröße und zeigt das Ergebnis in einem Satz („Quelle (2560×1440) · 60 fps · 28 Mbit/s · Hardware-Encoder (NVIDIA …) · Puffer 160 MB"). Clip-Länge, Speicherort, Audio, Hotkey, Monitor und Toast bleiben unverändert.
- **Galerie:** alle `*.mp4` und `*.png` im Speicherordner. Jede Zeile: Thumbnail (Windows-Shell), Dateiname, Dauer (bei Bildern keiner), Datum/Uhrzeit, Stern für Favoriten, Buttons „Play", „Im Explorer zeigen", „Löschen". Klick auf Zeile oder „Play" öffnet den Clip in der Abspielansicht der App, Screenshots im Standard-Bildbetrachter. Löschen fragt in der Zeile nach („Wirklich löschen?" / „Abbrechen", 4 s Timeout). Mausrad scrollt, rechts eine dezente Scrollleiste. Sortierung über das Settings-Menü: Neueste zuerst, Älteste zuerst, Größte, Name. Favoriten stehen in `%APPDATA%\saintclip\favorites.json` (nicht in `config.json`).
- **Fußzeile:** „Beenden" und links klein „v0.1". Fenster schließen blendet nur in den Tray aus.

### Abspielansicht (Player)

Klick auf einen Galerie-Eintrag oder „Play" öffnet eine große Abspielansicht im Fenster (kein externer Player).

- Großes Video, schwarzer Hintergrund, Seitenverhältnis bleibt erhalten.
- **Leertaste** oder „Play"/„Pause": abspielen/anhalten. „Nochmal" nach dem Ende.
- **Klick auf die Zeitleiste:** springt an die Stelle.
- **Esc** oder „‹ Zurück": zurück zur Galerie.
- **Ton an/aus:** Ton des Clips an- oder abschalten; „Kein Ton", wenn der Clip keine Audiospur hat.
- **Decoder:** Media Foundation mit Hardware-Decode (D3D11), Software-Fallback. Immer nur ein Decoder gleichzeitig; beim Schließen, beim Wechsel in den Tray und beim Beenden werden Decoder, Audio und Bitmap freigegeben. Eigenes Player-Thread nur bei offener Ansicht.
- Im Log: `Player: … Hardware-Decode ja/nein` und beim Schließen `Abspielansicht geschlossen; Decoder und Ton freigegeben.`

### Settings-Menü (drei Punkte rechts oben)

Kleines Menü, wenig Text, kurze Werte rechts. Einträge:

| Eintrag | Wirkung |
|---|---|
| Mikrofon | Aus / Standardgerät / Geräteliste (dasselbe wie auf der Hauptansicht) |
| Monitor | Hauptmonitor / einzelne Monitore / „Alle Monitore nebeneinander" |
| Speicherort | Ordnerdialog wie „Ändern" |
| Toast | Aus / Rechts oben / Links oben / Links unten / Rechts unten |
| Hotkey | öffnet die Hotkey-Liste (siehe unten) |
| Qualität | Low / Medium / High / Ultra |
| Audio | Liste der aktiven Apps mit Lautstärke (nur wenn Lautstärke pro App genutzt wird) |
| Spiel-Erkennung | Immer / Nur in Spielen / An/Aus per Hotkey |
| Advanced Mode | versteckter Zugang zur Erweitert-Ansicht (ganz unten) |

#### Clip-Hotkeys mit eigenen Längen

- Standard: **F9 = 30 s**, **F10 = 60 s**. Weitere Einträge (max. 3 insgesamt) sind in `config.json` möglich.
- Die Liste hat 2–3 Einträge; jeder Eintrag zeigt Taste und Länge und lässt beides ändern (Klick auf das Feld, dann Taste drücken). Der Cliplänge-Slider auf der Hauptansicht bleibt die Standard-Länge für den Haupt-Hotkey.
- Längen stehen pro Hotkey in `config.json`: `hotkey` + `clip_seconds` (Haupt-Hotkey) und `extra_hotkeys` (Liste aus `{ "key", "seconds" }`).
- Belegungskonflikt: kurze Meldung, der alte Hotkey bleibt aktiv. Während der Eingabe ist der Hotkey kurz abgemeldet; Esc, Klick daneben oder Fokusverlust stellen ihn wieder her.
- Der neue Haupt-Hotkey wird immer als Clip-Hotkey mit der aktuellen Standard-Länge gespeichert.

#### Screenshot-, Long-Recording- und Bookmark-Hotkey

| Funktion | Standard | Verhalten |
|---|---|---|
| Screenshot | **F11** | Speichert ein PNG des aktuellen Frames (Monitorwahl wie bei der Aufnahme, ohne Ton) im selben Ordner wie die Clips. Der Frame kommt einmal aus dem letzten Encoded-Stand (ein Kopiervorgang, kein zusätzlicher Dauerpfad). Erscheint in der Galerie als Bild-Eintrag. |
| Lange Aufnahme | **F12** | Start/Stop einer langen Aufnahme als normale Datei (kein Ringpuffer). Nur per Hotkey, kein großer Button. Während die Aufnahme läuft, zeigt das Fenster bzw. der Tray-Status „Lange Aufnahme läuft"; die Datei entsteht beim Stoppen. |
| Lesezeichen | **F8** | Setzt während einer langen Aufnahme eine Marke mit Zeitstempel. Beim Stoppen wird eine kleine Sidecar-Datei `<Name>.bookmarks.txt` neben der Aufnahme geschrieben. Keine eigene Ansicht. |

Die Hotkeys sind in `config.json` als `screenshot_hotkey`, `long_hotkey` und `bookmark_hotkey` gespeichert und im Menü änderbar.

### Overlay-Toast

Wenn ein Clip (oder Screenshot) gespeichert wurde, erscheint etwa 2 s lang ein kleines dunkles Kästchen (`#181818`, Rahmen `#2c2c2c`, Text „Clip gespeichert", unabhängig vom Theme). Eigenes Popup-Fenster ohne Aktivierung und ohne Fokusklau, klickdurchlässig, oberste Ebene. **Kein Sound** beim Speichern. Position: Rechts oben, Links oben, Links unten, Rechts unten oder ganz aus – einstellbar im Settings-Menü (oder im Advanced Mode unter „Hinweis beim Speichern"). Position in `toast_position`, an/aus in `toast`.

### Versteckter Advanced Mode

Kein sichtbarer „Erweitert"-Button. Zugang: Klick auf die kleine Versionsnummer „v0.1" unten links, Shift+Klick auf das Logo „saintclip" oder „Advanced Mode" unten im Settings-Menü. Zurück über „Zurück" oder „v0.1".

Enthalten:

| Einstellung | Steuerung | Wirkung |
|---|---|---|
| Auflösung | Quelle / 1440p / 1080p / 720p / 480p | Video-Pipeline neu (ohne Neustart) |
| FPS | 30 / 60 | Video-Pipeline neu |
| Bitrate | Segmente Automatisch/Manuell + Slider 1–40 Mbit/s | Video-Pipeline neu |
| Qualität | Low / Medium / High / Ultra | Video-Pipeline neu (nur bei Bitrate Automatisch) |
| Encoder | Auto / Hardware / Software | Video-Pipeline neu |
| Hotkey | Klick auf das Feld, dann Tastenkombination drücken; Esc bricht ab | sofort global neu registriert |
| Monitor | Dropdown mit Hauptmonitor, allen Monitoren und „Alle Monitore nebeneinander" | Video-Pipeline neu |
| Audio-Bitrate | Slider 64–320 kbit/s | Audio-Pipeline + AAC-Encoder neu |
| Puffergröße | Slider 64–1024 MB in 16er-Schritten | Ringpuffer-Limits sofort |
| Hinweis beim Speichern | Toast Ein / Aus | sofort |
| Mauszeiger aufnehmen | Ein / Aus | Video-Pipeline neu |
| Start with Windows | Ein / Aus | setzt/löscht `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\saintclip` (`"…\saintclip.exe" --tray`) |

Alle Regler wirken ohne Programmneustart. Es gibt daher keinen „Neustart nötig"-Hinweis; beim Ziehen von Bitrate, Audio-Bitrate und Puffer wird die Engine erst beim Loslassen benachrichtigt, damit nicht pro Pixel eine Pipeline neu startet. Cliplänge, Systemton und Mikrofonlautstärke gehen live an die Engine.

**Hotkey-Format:** F1–F12 auch ohne Modifikatoren; Buchstaben, Ziffern und andere Tasten nur mit Ctrl/Alt/Shift/Win, z. B. „Ctrl+Shift+F9", „Alt+F10". Ist die Kombination belegt, erscheint ein Hinweis und der alte Hotkey bleibt aktiv.

## Funktionen im Hintergrund

- **Bildschirmaufnahme:** Windows Graphics Capture (WGC). Standard ist der Hauptmonitor; wählbar sind einzelne Monitore und „Alle Monitore nebeneinander". Dafür gibt es pro Monitor einen WGC-Stream; die Bilder werden im D3D11-Videoprozessor nebeneinander in eine NV12-Textur gesetzt (kein CPU-Kompositing), mit der Höhe des Hauptmonitors, linksbündig, Breiten skaliert und summiert. Frames kommen als D3D11-Texturen (BGRA) und werden per D3D11-Videoprozessor auf die Zielauflösung skaliert und nach NV12 gewandelt.
- **Fullscreen-Spiele:** Die Aufnahme hängt am Monitor, nicht am Fenster. Ein Fenster-/Fullscreen-Wechsel (Alt+Tab, Valorant & Co.) beendet die Aufnahme nicht; bei Größen- oder Frame-Fehlern wird die Quelle neu aufgebaut. Im Log steht `Capture: WARNUNG Frames sind schwarz/leer …`, wenn ~2 s lang nur schwarze Frames ankommen.
- **Laufende Kodierung:** Media Foundation H.264. Encoder-Auswahl `auto`/`hardware` probiert NVENC, AMD AMF, Intel Quick Sync und fällt sonst auf den Software-H.264-Encoder zurück; `software` nutzt nur Software. Hardware-MFTs werden asynchron eventbasiert angesteuert.
- **Ringpuffer im RAM:** Fertig kodierte H.264-Pakete und AAC-Frames mit Zeitstempel. Standard: letzte 30 s + Reserve. Beim Speichern wird nichts nachkodiert; die passenden Pakete gehen direkt in eine MP4 (eigener ISO-BMFF-Muxer in `src/mp4.rs`). Die Puffergröße begrenzt den RAM (aufgeteilt 4/5 Video, 1/5 Audio); reicht sie nicht für Clip-Länge + Reserve bei der aktuellen Bitrate, werden Clips kürzer statt RAM zu sprengen.
- **Audio:** WASAPI-Loopback des Standard-Wiedergabegeräts (Systemton, immer aktiv) und optional ein Mikrofon. Beide werden auf 48 kHz/Stereo gebracht, mit ihren Lautstärken gemischt und als AAC-LC mit der eingestellten Audio-Bitrate (Standard 192 kbit/s) gemuxt. Bei Stille erzeugt der Loopback-Thread Silence-Blöcke.
- **Lautstärke pro App:** Im Mixer wird der Pegel pro Audio-Session (App) skaliert, bevor der Ton in AAC geht (z. B. Spiel 100 %, Discord 70 %, Musik 35 %). Die Windows-Lautstärke der App wird dabei nicht verändert. Die Liste der aktiven Apps steht im Settings-Menü unter Audio; die Werte stehen in `config.json` unter `app_volumes` (`[{ "name": "Discord", "volume": 0.7 }]`). Ohne eigene App-Werte bleibt der bisherige, günstige Loopback-Pfad aktiv. Mit App-Werten wird pro aktiver Audio-App ein WASAPI-Prozess-Loopback genutzt und im Mixer multipliziert – keine zusätzlichen Threads für die Skalierung selbst, nur die App-Streams.
- **Spiel-Erkennung:** Drei Modi in `game_mode`: `always` (Standard, Verhalten wie bisher), `games` („Nur in Spielen") und `toggle` („An/Aus per Hotkey", Standard-Taste F7, in der Hotkey-Liste änderbar). In `games` prüft die Engine alle 5 s mit einem billigen Prozess-Snapshot (kein WMI, kein Dauer-Thread), ob ein Spiel läuft: bekanntes Spiel-Prozessname oder Vollbild-Fenster eines eigenen Prozesses (nicht Explorer/Desktop). Ohne Spiel werden Capture und Encoder gestoppt und freigegeben (Status „Pausiert", Log `Spiel beendet, Capture pausiert.`); mit Spiel starten sie neu (Log `Spiel erkannt: …`). In `toggle` schaltet der Hotkey (Standard F7) die Aufnahme an/aus.
- **Cliplänge live:** Video- und Audio-Retention werden im laufenden Ringpuffer geändert und ältere Pakete sofort verworfen. Der Clip beginnt am letzten Keyframe vor „jetzt minus Clip-Länge" und kann daher bis etwa 1 s länger sein.
- **Live-Neustart:** Auflösung, FPS, Encoder, Qualität, Bitrate, Mauszeiger und Monitor stoppen und starten nur die Video-Pipeline (Capture + Encoder); Mikrofon und Audio-Bitrate nur die Audio-Pipeline (WASAPI + AAC). Verspätete Events alter Pipelines werden über einen Generation-Zähler verworfen. Der Ringpuffer startet nach einem Pipeline-Neustart neu; bis zum nächsten Keyframe kann der erste Clip danach kürzer sein.
- **Stiller Desktop:** WGC liefert nur Frames bei Änderung. Der Capture-Thread wiederholt den letzten Frame im Ziel-FPS-Takt, damit der Videoring nicht veraltet.
- **Speichern:** `saintclip_JJJJMMTT_HHMMSS.mp4` (UTC) in den Zielordner (Standard `%USERPROFILE%\Videos\saintclip`), atomar über `.part`. In Konsole und Logdatei erscheint `gespeichert: <Pfad> (...)`.
- **Screenshot:** gleicher Zeitstempel-Name mit `.png`, aus dem zuletzt aufgenommenen NV12-Frame über WIC geschrieben (einmalig, nur beim Hotkey).
- **Lange Aufnahme:** eigene Datei ohne Ringpuffer; beim Stoppen wird sie wie ein Clip gemuxt. Die Lesezeichen stehen als `mm:ss.s`-Zeilen in `<Name>.bookmarks.txt` daneben.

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
- **Start mit `--tray`:** kein Fenster, nur Tray-Icon, Hotkeys und Aufnahme laufen. Doppelklick auf die App zeigt das Fenster.
- **Einzelinstanz:** Ein zweiter Start erzeugt kein zweites Tray-Icon und keine zweite Aufnahme; er holt das Fenster der laufenden Instanz nach vorn. Ist das Fenster minimiert, wird es wiederhergestellt (`SW_RESTORE`); bei `--tray` beendet sich der zweite Start still.
- **Deinstallieren:** entfernt Programm, Verknüpfungen und Autostart-Eintrag aus „Apps & Features“. `%APPDATA%\saintclip` (Konfiguration, Favoriten, Log) und die Clips in `%USERPROFILE%\Videos\saintclip` bleiben erhalten.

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
  "clip_seconds": 30,
  "save_dir": "",
  "microphone": "default",
  "encoder": "auto",
  "quality": "high",
  "resolution": "720p",
  "fps": 30,
  "hotkey": "F9",
  "extra_hotkeys": [{ "key": "F10", "seconds": 60 }],
  "screenshot_hotkey": "F11",
  "long_hotkey": "F12",
  "bookmark_hotkey": "F8",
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
  "app_volumes": []
}
```

| Feld | Bedeutung |
|---|---|
| `clip_seconds` | Clip-Länge des Haupt-Hotkeys in Sekunden, 5–120. Standard 30. Beginnt am letzten Keyframe davor (bis ~1 s länger). |
| `save_dir` | Zielordner. Leer = `%USERPROFILE%\Videos\saintclip`. `%VAR%`-Umgebungsvariablen werden ersetzt. |
| `microphone` | `"off"` = aus; `"default"` = Windows-Standard-Aufnahmegerät (Standard, auch für leere alte Werte); sonst exakter Gerätename (Dropdown) bzw. Teilname aus älteren Konfigurationen. Vorhandene Geräteauswahl bleibt erhalten. |
| `encoder` | `"auto"` = Hardware versuchen, sonst Software; `"hardware"` = nur Hardware-Kandidaten (mit Software-Fallback im Encoder-Worker); `"software"` = nur Software-H.264. Alte Werte `"nvidia"`, `"amd"`, `"intel"` werden toleriert und wie `"auto"` behandelt. |
| `quality` | `"low"`, `"medium"`, `"high"`, `"ultra"` (Bitrate pro Pixel/Bild; wirkt nur bei `bitrate_mbps: null`). |
| `resolution` | `"source"`, `"1440p"`, `"1080p"`, `"720p"`, `"480p"` (auch andere Werte wie `"360p"` möglich). Nie hochskaliert, Breite/Höhe gerade. |
| `fps` | Maximale Bildrate 15–60; UI bietet 30/60. |
| `hotkey` | Haupt-Clip-Hotkey, `"F1"`–`"F12"` oder Kombination mit `Ctrl+`, `Alt+`, `Shift+`, `Win+`, z. B. `"Ctrl+Shift+F9"`. Standard `"F9"`. |
| `extra_hotkeys` | Weitere Clip-Hotkeys mit eigener Länge, max. 3 Einträge, je `{ "key": "F10", "seconds": 60 }`. Standard: F10 = 60 s. |
| `screenshot_hotkey` | Hotkey für PNG-Screenshots. Standard `"F11"`. |
| `long_hotkey` | Hotkey zum Starten/Stoppen der langen Aufnahme. Standard `"F12"`. |
| `bookmark_hotkey` | Hotkey für Lesezeichen während der langen Aufnahme. Standard `"F8"`. |
| `bitrate_mbps` | `null` = automatisch aus Qualität; sonst feste Bitrate 1–40 Mbit/s. |
| `capture_cursor` | Mauszeiger mit aufnehmen. |
| `system_volume`, `microphone_volume` | Lautstärke beim Mischen, 0.0–2.0. |
| `audio_bitrate_kbps` | AAC-Bitrate 64–320 kbit/s, Standard 192. |
| `buffer_mb` | RAM-Limit des Ringpuffers, 64–1024 MB, Standard 256 (4/5 Video, 1/5 Audio). |
| `monitor` | `-2` = Hauptmonitor (Standard), `-1` = alle Monitore nebeneinander, `0`–`15` = einzelner Monitor (Index). |
| `toast` | „Clip gespeichert"-Overlay an/aus. |
| `toast_position` | `"top_right"`, `"top_left"`, `"bottom_left"`, `"bottom_right"` (Standard). |
| `game_mode` | `"always"` (Standard), `"games"` (nur in Spielen aufnehmen), `"toggle"` (An/Aus per Hotkey). |
| `game_toggle_hotkey` | Taste für Modus `toggle`. Standard `"F7"`. |
| `app_volumes` | Lautstärke pro App für den Clip-Mix, max. 16 Einträge, je `{ "name": "Discord", "volume": 0.7 }`, 0.0–2.0. Ändert nicht die Windows-Lautstärke. |

Weitere Dateien im selben Ordner: `saintclip.log` (wird ab 1 MB nach `saintclip.log.old` rotiert) und `favorites.json` (Favoriten-Stern in der Galerie).

## Projektstruktur

```
src/
  main.rs      Einstieg: Konsole/Log, DPI, Konfiguration, UI starten
  config.rs    config.json laden/speichern, Auflösung, Bitrate, Hotkey-Parsing, Retention/Puffer
  capture.rs   WGC-Monitoraufnahme (Monitorauswahl, alle Monitore), D3D11-Videoprozessor, Frame-Wiederholung
  audio.rs     WASAPI-Loopback + Mikrofon, Geräte-/App-Liste, Lautstärke pro App, Mixer, VolumeControl
  encoder.rs   Media Foundation: Video-MFT-Auswahl, H.264, AAC, Worker-Threads, Generationen
  buffer.rs    Ringpuffer für kodierte Pakete, Clip-Bereich ab Keyframe, Live-Limits
  mp4.rs       ISO-BMFF-Muxer (ftyp/mdat/moov, avcC, esds, stts/stss/stsc/stsz/stco)
  clip.rs      Clip zusammensetzen und atomar speichern
  engine.rs    Threads/Pipelines verdrahten, Live-Neustart, Save/Shot/Long/Bookmark, Spiel-Erkennung, Status
  player.rs    In-App-Player (Media Foundation Hardware-Decode, Ton über waveOut)
  game.rs      Spiel-Erkennung (Prozess-Snapshot, Vollbild-Fenster, bekannte Spiele)
  screenshot.rs PNG schreiben (WIC) und NV12→BGRA
  favorites.rs Favoriten-Liste (`favorites.json`)
  autotune.rs  Hardware-Erkennung und Empfehlungsregeln („PC einrichten")
  gallery.rs   Clipliste (MP4/PNG), Sortierung, Dauer aus MP4 (mvhd), Datum/Dauer formatieren
  theme.rs     Windows-Theme erkennen, Farben, DWM-Titelleiste
  toast.rs     Overlay-Toast (eigenes Popup-Fenster, GDI, 2 s)
  tray.rs      Tray-Icon (monochrom, zur Laufzeit gezeichnet), Kontextmenü
  ui/
    mod.rs     App-Zustand, Events, Hit-Tests, Popups, Hotkeys, Player-Ansicht, Fenster, Timer
    layout.rs  Layout der Haupt-, Advanced-, Player- und Menü-Ansicht (logische Pixel, DPI-Skalierung)
    draw.rs    Direct2D/DirectWrite-Renderer, Galerie-Thumbnails (Shell + WIC), Player-Bitmap
  log.rs       Logdatei + Konsole
  util.rs      UTC-Zeitstempel und Dateinamen
build.rs       Icon/Versionsinfo in die EXE (nur Windows-Host)
assets/saintclip.ico   monochromes Icon (Ring/Punkt auf dunklem Grund)
```

## Geprüft (in der Cloud unter Linux)

1. `cargo xwin check --target x86_64-pc-windows-msvc` – kompiliert ohne Fehler.
2. `cargo xwin build --release --target x86_64-pc-windows-msvc` – Release-EXE gebaut: `saintclip.exe` (PE32+ GUI, x86-64).
3. Unit-Tests der plattformunabhängigen Module in einem Linux-Testharness (`config`, `buffer`, `mp4`, `clip`, `util`, `gallery`, `autotune`, `favorites`, `game`, `screenshot`): u. a. Hotkey-Kombinationen, Sanitize der neuen Felder, Retention-/Puffer-Limits live, Dauer-Parsing aus generierter MP4, Sortierung, Autotune-Regeln, Spielnamen-Erkennung, NV12→BGRA.
4. Muxer mit **echten** H.264- und AAC-Daten (bereits in Stück 1): 5 s 1280×720, 30 fps, H.264 High Profile (libx264), AAC-LC 48 kHz Stereo. Die mit `saintclip` gebaute MP4 wurde von FFmpeg fehlerfrei dekodiert; alle Videoframes waren bitidentisch. Das prüft Muxer und Bitstrom-Normalisierung, nicht die Windows-Encoder.

Nicht ausgeführt (Windows-Laufzeit): Direct2D-Zeichnung, Theme-Umschaltung, Maus-/Tastatur-Hit-Tests, Popups, Hotkey-Eingabe, Ordnerdialog, Shell-Thumbnails, Toast-Fenster, WGC mit Monitorauswahl und „Alle Monitore", Media-Foundation-Encoder und -Decoder (Player), WASAPI inkl. Lautstärke pro App, Tray, Live-Neustarts, Spiel-Erkennung, Screenshot-PNG, lange Aufnahme.

## Noch auf dem Windows-PC (lus) zu testen

- [ ] Start der EXE, Fenster zeichnet korrekt (Dark und Light), Schrift/Texte lesbar, Titelleiste passend; Theme live umschalten bei laufender App
- [ ] DPI-Skalierung 100 %, 125 %, 150 %: Layout, Slider, Popups, Menü, Galerie, Player; kleines Display (Fensterhöhe wird begrenzt, Galerie scrollt)
- [ ] Zweiter Start bei minimiertem Fenster: Fenster wird wiederhergestellt und nach vorn geholt (`SW_RESTORE`), kein zweites Tray-Icon, keine zweite Aufnahme
- [ ] Großer Clip-Button und globaler Hotkey F9 (30 s) sowie F10 (60 s, Standard) auch in Spielen; Status wechselt „Läuft" / „Aufnahme aus"; Fehlerfälle (z. B. Encoder nicht verfügbar) in der Meldungszeile
- [ ] Cliplänge-Slider 5–120 s live: Wert ändert sich, Haupt-Hotkey nutzt neue Länge, F10 behält seine eigene Länge, kein Neustart, kein Absturz beim Ziehen und Loslassen außerhalb des Fensters
- [ ] Settings-Menü (drei Punkte): öffnet/schließt, Einträge Mikrofon, Monitor, Speicherort, Toast, Hotkey, Qualität, Audio, Spiel-Erkennung, Advanced Mode; Klick daneben schließt; „PC einrichten" bleibt auf der Hauptansicht sichtbar
- [ ] Hotkey-Liste: 2–3 Einträge, Taste und Länge ändern, Esc/Abbruch, belegte Kombination (Meldung, alter Hotkey bleibt), während der Eingabe ist der Hotkey abgemeldet; Werte in `config.json`
- [ ] Screenshot F11: PNG entsteht im Clip-Ordner, Bild entspricht dem aktuellen Frame, Monitorwahl wie Aufnahme, kein Ton, Eintrag in der Galerie, Klick öffnet Bildbetrachter; bei mehreren Monitoren Bildbreite = kombiniertes Bild
- [ ] Lange Aufnahme F12: Start/Stop, Hinweis im Fenster/Tray dass sie läuft, Datei ist nach Stop abspielbar und vollständig; währenddessen normaler Clip-Hotkey prüfbar; Speicher/CPU beobachten
- [ ] Lesezeichen F8 während langer Aufnahme: Einträge mit Zeitstempel, `<Name>.bookmarks.txt` liegt neben der Datei; F8 ohne lange Aufnahme tut nichts
- [ ] Spiel-Erkennung: Modus „Immer" (Standard) ändert nichts; „Nur in Spielen": Valorant starten → Log `Spiel erkannt: …`, beenden → Log `Spiel beendet, Capture pausiert.`, Status „Pausiert"; „An/Aus per Hotkey": Hotkey pausiert/startet
- [ ] Lautstärke pro App: Dialog unter Audio listet aktive Apps; z. B. Discord 70 %, Musik 35 %, Spiel 100 % → im Clip hörbar anders, Windows-Lautstärke der Apps bleibt unverändert; ohne App-Werte keine Änderung
- [ ] Galerie: Thumbnails (auch nach Neustart), Dauer, Datum/Uhrzeit, Klick/Play öffnet Player, „Im Explorer zeigen", Löschen mit Bestätigung/Abbrechen/Timeout, Scrollen mit Mausrad, leere Galerie, viele Clips (> 10), defekte/MP4 ohne Thumbnail zeigt „MP4"-Platzhalter
- [ ] Galerie-Favoriten: Stern per Klick (öffnet nicht den Player), Stern bleibt nach Neustart (`favorites.json`), Favoriten stehen nicht in `config.json`; Sortierung Neueste/Älteste/Größte/Name
- [ ] Abspielansicht: Klick auf Galerie-Eintrag/„Play" öffnet großes Video, Leertaste Play/Pause, Klick auf Zeitleiste springt, Zeit/Dauer klein, „Ton an/aus", Esc bzw. „‹ Zurück" zurück; Log `Player: … Hardware-Decode ja/nein`; nach Schließen/Beenden keine Decoder-Reste und CPU-Last zurück auf Leerlauf
- [ ] Speicherort: „Ändern" (Ordnerdialog, Abbrechen, leerer/ungültiger Ordner), Pfadanzeige, „Ordner öffnen", neue Clips landen sofort im neuen Ordner; Umlaute/Leerzeichen im Pfad
- [ ] Mikrofon-Dropdown: Geräte werden gelistet („Aus", „Standardgerät", USB/Headset), Wechsel ohne Neustart, „Aus" deaktiviert Regler; Mikrofon- und Systemton-Lautstärke live (0–200 %, 5-%-Schritte), Systemton immer hörbar, Audio im Clip korrekt gemischt; alte `config.json` ohne Mikrofonwert wird „Standardgerät" (vorhandene Geräteauswahl bleibt)
- [ ] „PC einrichten": Ausgabe-Satz passt zu den erkannten Werten, Einstellungen landen in `config.json`, Aufnahme läuft danach ohne Neustart mit neuem Encoder/neuer Auflösung; auf schwachem PC Software-Encoder prüfen (Log)
- [ ] Advanced Mode: Klick auf „v0.1", Shift+Klick aufs Logo, „Advanced Mode" im Menü; alle Segmente/Slider; Auflösung, FPS, Bitrate (Auto → Manuell per Klick), Qualität, Encoder, Hotkey, Monitor, Audio-Bitrate, Puffergröße, Toast, Mauszeiger jeweils live
- [ ] Monitor-Dropdown auf Multimonitor: „Hauptmonitor", einzelne Monitore, „Alle Monitore nebeneinander" (Höhe = Hauptmonitor, linksbündig, Breiten summiert), primärer Marker; Verhalten, wenn ein Monitor getrennt wird
- [ ] Toast: Positionen Rechts oben, Links oben, Links unten, Rechts unten und „Aus"; erscheint ~2 s, ohne Fokus zu klauen (auch über Spielen/Vollbild), kein Sound; nach Neustart erhalten
- [ ] Fullscreen/Valorant: Aufnahme läuft im exklusiven Fullscreen weiter, Alt+Tab (Fenster/Fullscreen) killt sie nicht; Log auf `Capture: WARNUNG Frames sind schwarz/leer` und `neu aufgebaut` prüfen
- [ ] Persistenz: alle Einstellungen in `config.json`, nach „Beenden" und Neustart erhalten; Konfiguration aus Stück 1/A ohne neue Felder wird ergänzt, ohne Werte zu überschreiben
- [ ] „Beenden" aus Hauptfenster und Tray, X blendet nur in Tray aus, Tray-Icon monochrom, Tray-Menü (Anzeigen, Clip speichern, Ordner öffnen, Konfiguration bearbeiten), Tooltip mit Hotkey; Tray-Hinweis bei laufender langer Aufnahme
- [ ] Encoder-Auswahl im Log prüfen (Hardware vs. Software); Hardware-Encoder-Pfad ist weiterhin ungetestet
- [ ] Speicherbedarf im Leerlauf, bei 120 s/1024 MB Puffer und während langer Aufnahme; CPU-/GPU-Last; Verhalten bei Puffer kleiner als Cliplänge (Clip wird kürzer)
- [ ] Verhalten bei Monitorauflösungs-/DPI-Wechsel, Sperrbildschirm, GPU-Treiber-Neustart (nicht abgefangen; ggf. Einstellung ändern oder neu starten)
- [ ] Exe-Icon im Explorer (nur bei nativem Windows-Build mit `rc.exe`)

## Bekannte Grenzen (v0.1)

- Keine Bildschirm-/Fensterauswahl, nur ganze Monitore; Monitorauflösungswechsel zur Laufzeit wird nicht automatisch erkannt (Video-Pipeline startet bei einer Einstellungsänderung, Auto-Setup oder Spiel-Wechsel neu).
- Kein Ton-Alarm, keine Cloud, kein Upload, kein Login, keine Telemetrie.
- Hardware-Encoder laufen über Media Foundation; lehnt ein Hersteller-MFT System-Speicher-Eingabe ab, greift der Software-Fallback (Log prüfen).
- Thumbnails kommen von der Windows-Shell; fehlt ein Codec/Thumbnail-Provider, zeigt die Zeile „MP4".
- Spiel-Erkennung ist eine Heuristik (bekannte Prozessnamen oder Vollbild-Fenster eines eigenen Prozesses); Fenster-Vollbild ohne Rand wird nur über den Prozessnamen erkannt.
- Lautstärke pro App nutzt Windows-Prozess-Loopback (Windows 10 2004 oder neuer) und startet nur dann einen Capture-Thread pro aktiver Audio-App; ohne App-Werte bleibt der einfache Loopback-Pfad.
- Die lange Aufnahme hält ihre codierten Pakete bis zum Stoppen im RAM; die Datei entsteht erst beim Stoppen.
- Keine Code-Signatur; Windows SmartScreen kann beim ersten Start warnen.
