import hashlib
p = "src/ui/mod.rs"
s = open(p, encoding="utf-8").read()
reps = [
 ('hotkey_from_parts, key_name, parse_hotkey_combo', 'hotkey_from_parts, parse_hotkey_combo'),
 ('    /// Unregisters all old hotkeys and registers the new set. Restores the old\n    /// set on conflict.\n    fn register_set(&mut self, new_set: &[(i32, Hotkey)]) -> Result<()> {\n        let old = std::mem::take(&mut self.hotkeys);',
  '    /// Unregisters all old hotkeys and registers the new set. Restores the\n    /// previously registered set on any conflict.\n    fn register_set(&mut self, new_set: &[(i32, Hotkey)]) -> Result<()> {\n        let old = self.hotkeys.clone();'),
 ('            for (id, hk_old) in old {', '            self.hotkeys.clear();\n            for (id, hk_old) in old {'),
 ('        self.unregister_all();\n        self.hotkey_target = Some(target);',
  '        // Unregister the current hotkeys but keep the list, so register_set can\n        // restore exactly these if the new set fails (e.g. a key in use).\n        for (id, _) in &self.hotkeys {\n            unsafe {\n                let _ = UnregisterHotKey(self.hwnd, *id);\n            }\n        }\n        self.hotkey_target = Some(target);'),
 ('            let Some(combo) = hotkey_from_parts(modifiers, vk) else {\n                self.cancel_hotkey_capture();\n                self.set_notice(format!(\n                    "Key {} is not supported (F1–F12, or a letter/digit with Ctrl/Alt/Shift).",\n                    key_name(vk)\n                ));\n                return;\n            };',
  '            let Some(combo) = hotkey_from_parts(modifiers, vk) else {\n                // Ignore unknown/invalid keys (e.g. VK_PACKET 0xE7) silently;\n                // keep waiting for a supported key, Esc cancels.\n                return;\n            };'),
]
for a, b in reps:
    assert s.count(a) == 1, a[:50]
    s = s.replace(a, b)
open(p, "w", encoding="utf-8", newline="\n").write(s)
data = s.encode("utf-8")
sha = hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()
print("blob", sha)
assert sha == "3e7cd27b0044a91da2007765c851a445f97a5398", sha
