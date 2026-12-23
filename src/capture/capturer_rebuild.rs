//! Quellen-Neuaufbau und Schliessen der Aufnahme.

use super::prelude::*;
use super::source::FrameSource;
use super::Capturer;
use super::*;

impl Capturer {
    /// Baut eine WGC-Quelle neu auf (z. B. nach Fullscreen-/Aufloesungswechsel)
    /// und aktualisiert Komposition und Stream-Rechtecke.
    pub(super) fn rebuild_source(&mut self, idx: usize) -> Result<()> {
        let old_w = self.sources[idx].pool_w;
        let old_h = self.sources[idx].pool_h;
        let target = self.sources[idx].target;
        let name = self.sources[idx].device_name.clone();
        self.sources[idx].shutdown();
        let new_src = FrameSource::create(
            &self.interop,
            target,
            &name,
            &self.winrt_device,
            self.include_cursor,
        )?;
        let new_w = new_src.pool_w;
        let new_h = new_src.pool_h;
        self.sources[idx] = new_src;

        // Komposition neu berechnen (Hoehe bleibt die des Hauptmonitors; wenn
        // der Hauptmonitor selbst betroffen ist, neue Hoehe uebernehmen).
        let comp_h = if self.all_monitors {
            if self.sources[idx].logical_x == 0 && self.sources.len() > 1 {
                // Nicht zwingend der Hauptmonitor; bisherige Hoehe beibehalten,
                // ausser es ist der einzige Monitor.
                self.composite_h
            } else {
                even(new_h as u32)
            }
        } else {
            even(new_h as u32)
        };
        self.composite_h = comp_h;
        let mut x = 0u32;
        for src in self.sources.iter_mut() {
            src.logical_x = x;
            src.logical_w = if self.all_monitors {
                scaled_width(even(src.pool_w as u32), even(src.pool_h as u32), comp_h)
            } else {
                even(src.pool_w as u32)
            };
            x = x.saturating_add(src.logical_w);
        }
        self.composite_w = even(x.max(2));
        self.source_width = self.composite_w;
        self.source_height = self.composite_h;

        if self.out_view.is_some() {
            self.configure_output(self.width, self.height)?;
        }
        log::info(&format!(
            "Capture: {} rebuilt (size old {}x{} -> new {}x{}, composition {}x{}).",
            self.sources[idx].device_name, old_w, old_h, new_w, new_h, self.composite_w, self.composite_h
        ));
        Ok(())
    }
    pub(super) fn close(&mut self) {
        for src in self.sources.iter_mut() {
            src.shutdown();
        }
        self.clear_mem();
    }
}
