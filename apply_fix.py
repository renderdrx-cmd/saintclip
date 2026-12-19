import pathlib

def r(p, old, new):
    f = pathlib.Path(p)
    s = f.read_text(encoding='utf-8')
    assert old in s, (p, old[:60])
    f.write_text(s.replace(old, new, 1), encoding='utf-8')

r('src/capture/frame_helper.rs',
'''                log::info(&format!("Screenshot saved: {}", path.display()));
                let _ = events.send(EngineEvent::ScreenshotSaved { path });''',
'''                // Logged once by the engine when it handles ScreenshotSaved.
                let _ = events.send(EngineEvent::ScreenshotSaved { path });''')

r('src/capture/frame_helper.rs',
'''                log::error(&format!("Screenshot failed: {e:#}"));
                let _ = events.send''',
'''                // Logged once by the engine when it handles ScreenshotFailed.
                let _ = events.send''')

r('src/config.rs',
'''            .and_then(|text| serde_json::from_str::<Config>(&text).context("invalid JSON"))''',
'''            .and_then(|text| {
                // Tolerate a UTF-8 BOM at the start of the file.
                let text = text.strip_prefix('\\u{feff}').unwrap_or(&text);
                serde_json::from_str::<Config>(text).context("invalid JSON")
            })''')

r('src/config.rs',
'''    pub fn clip_seconds_100ns(&self) -> i64 {
        self.clip_seconds as i64 * 10_000_000
    }

    pub fn frame_duration_100ns(&self) -> i64 {
        10_000_000 / self.fps.max(1) as i64
    }
''',
'''    pub fn frame_duration_100ns(&self) -> i64 {
        10_000_000 / self.fps.max(1) as i64
    }

    /// Longest clip length in seconds: the main clip or any extra hotkey clip.
    pub fn max_clip_seconds(&self) -> u32 {
        let mut max = self.clip_seconds;
        for e in &self.extra_hotkeys {
            max = max.max(e.seconds.clamp(MIN_CLIP_SECONDS, MAX_CLIP_SECONDS));
        }
        max
    }
''')

r('src/config.rs', 'self.clip_seconds_100ns()\n            + 2', 'self.max_clip_seconds() as i64 * 10_000_000\n            + 2')
r('src/config.rs', 'self.clip_seconds_100ns() + 50_000_000', 'self.max_clip_seconds() as i64 * 10_000_000 + 50_000_000')

r('src/config.rs',
'''        // 30 s Clip + 2 GOPs (2 s) + 2 s Reserve.
        let expected = 34 * 10_000_000i64;
        assert!((c.video_retention_100ns() - expected).abs() <= 100);
        assert_eq!(c.audio_retention_100ns(), 35 * 10_000_000);
        assert_eq!(c.buffer_limit_bytes(), 256 * 1024 * 1024);''',
'''        // Default F10 = 60 s: 60 s + 2 GOPs (2 s) + 2 s Reserve.
        assert_eq!(c.max_clip_seconds(), 60);
        let expected = 64 * 10_000_000i64;
        assert!((c.video_retention_100ns() - expected).abs() <= 100);
        assert_eq!(c.audio_retention_100ns(), 65 * 10_000_000);
        assert_eq!(c.buffer_limit_bytes(), 256 * 1024 * 1024);

        let mut long = Config::default();
        long.clip_seconds = 100;
        assert_eq!(long.max_clip_seconds(), 100);
        assert!((long.video_retention_100ns() - 104 * 10_000_000i64).abs() <= 100);
        assert_eq!(long.audio_retention_100ns(), 105 * 10_000_000);

        let mut short = Config::default();
        short.clip_seconds = 30;
        short.extra_hotkeys = vec![ExtraHotkey { key: "F10".into(), seconds: 999 }];
        assert_eq!(short.max_clip_seconds(), 120);''')

r('src/engine.rs', 'Some(mic) => format!("ja ({mic})"),', 'Some(mic) => format!("yes ({mic})"),')
r('src/engine.rs',
'''                    || new.resolution != config.resolution
                    || new.fps != config.fps''',
'''                    || new.resolution != config.resolution
                    || new.aspect_ratio != config.aspect_ratio
                    || new.fps != config.fps''')
r('src/engine.rs',
'''                        "Configuration applied: clip {} s, {} fps, resolution '{}', encoder '{}', bitrate {:?} Mbit/s, buffer {} MB, audio {} kbit/s, hotkey {}",
                        new.clip_seconds,
                        new.fps,
                        new.resolution,
                        new.encoder,''',
'''                        "Configuration applied: clip {} s, {} fps, resolution '{}', aspect '{}', encoder '{}', bitrate {:?} Mbit/s, buffer {} MB, audio {} kbit/s, hotkey {}",
                        new.clip_seconds,
                        new.fps,
                        new.resolution,
                        new.aspect_ratio,
                        new.encoder,''')
r('src/player.rs',
'''                    if hw_decode { "ja" } else { "nein" },
                    if has_audio { "ja" } else { "nein" }''',
'''                    if hw_decode { "yes" } else { "no" },
                    if has_audio { "yes" } else { "no" }''')
print('patched')
