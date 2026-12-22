//! Automatic updates from GitHub releases (the only network feature).
//!
//! No telemetry, no account, no upload, no other server. Pure logic (version
//! compare, asset choice, switch decisions, SHA-256) is tested on every host;
//! WinHTTP code is Windows only.

use std::path::{Path, PathBuf};

pub const RELEASES_URL: &str =
    "https://api.github.com/repos/renderdrx-cmd/saintclip/releases/latest";
pub const USER_AGENT: &str = concat!("saintclip/", env!("CARGO_PKG_VERSION"));

/// UI tick is 500 ms (2 ticks per second).
pub const TICKS_PER_SECOND: u32 = 2;
/// First check a few seconds after start.
pub const STARTUP_CHECK_TICKS: u32 = 3 * TICKS_PER_SECOND;
/// Repeat check every 6 hours.
pub const CHECK_INTERVAL_TICKS: u32 = 6 * 60 * 60 * TICKS_PER_SECOND;

// ----------------------------------------------------------------------
// Version compare
// ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub core: Vec<u64>,
    pub prerelease: bool,
}

pub fn parse_version(text: &str) -> Option<Version> {
    let s = text.trim();
    let s = s
        .strip_prefix('v')
        .or_else(|| s.strip_prefix('V'))
        .unwrap_or(s);
    if s.is_empty() {
        return None;
    }
    let (before_build, _) = match s.find('+') {
        Some(i) => (&s[..i], &s[i + 1..]),
        None => (s, ""),
    };
    let (core, prerelease) = match before_build.find('-') {
        Some(i) => (&before_build[..i], true),
        None => (before_build, false),
    };
    if core.is_empty() {
        return None;
    }
    let mut nums = Vec::new();
    for part in core.split('.') {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        nums.push(part.parse::<u64>().ok()?);
    }
    Some(Version {
        core: nums,
        prerelease,
    })
}

/// True when `remote` is a newer version than `current`.
pub fn is_newer(remote: &str, current: &str) -> bool {
    let (Some(r), Some(c)) = (parse_version(remote), parse_version(current)) else {
        return false;
    };
    let len = r.core.len().max(c.core.len());
    for i in 0..len {
        let a = r.core.get(i).copied().unwrap_or(0);
        let b = c.core.get(i).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    // Same numbers: a stable release is newer than a prerelease of it.
    if r.prerelease != c.prerelease {
        return !r.prerelease && c.prerelease;
    }
    false
}

// ----------------------------------------------------------------------
// Release / asset selection
// ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetInfo {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// Version without a leading `v` (e.g. `0.2.0`).
    pub version: String,
    pub asset: Option<AssetInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub digest: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<RawAsset>,
    #[serde(default)]
    digest: Option<String>,
}

/// Asset file name for a version, e.g. `saintclip-0.2.0-setup.exe`.
pub fn asset_name(version: &str) -> String {
    format!("saintclip-{version}-setup.exe")
}

/// Core version without prerelease/build suffix, e.g. `9.9.9-test` -> `9.9.9`.
fn release_base_version(version: &str) -> &str {
    version.split(['-', '+']).next().unwrap_or(version)
}

/// Human-readable installer pattern shown when no asset matches.
pub fn asset_hint(version: &str) -> String {
    format!(
        "saintclip-{}-setup*.exe",
        release_base_version(version)
    )
}

/// Tolerant installer asset match: `saintclip-<x.y.z>-setup*.exe` for the
/// core version from the tag (prerelease suffixes such as `-test` are cut).
fn matches_installer_asset(name: &str, base_version: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let prefix = format!("saintclip-{}-setup", base_version.to_ascii_lowercase());
    lower.starts_with(&prefix) && lower.ends_with(".exe") && lower.len() >= prefix.len() + 4
}

/// Parses the GitHub "latest release" JSON and picks the installer asset.
pub fn parse_release(json: &str) -> Result<ReleaseInfo, String> {
    let raw: RawRelease = serde_json::from_str(json).map_err(|e| format!("invalid release JSON: {e}"))?;
    let tag = raw.tag_name.trim();
    let version = tag
        .strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag)
        .to_string();
    if parse_version(&version).is_none() {
        return Err(format!("invalid release tag '{}'", raw.tag_name));
    }
    let base_version = release_base_version(&version);
    let asset = raw
        .assets
        .iter()
        .find(|a| matches_installer_asset(&a.name, base_version))
        .and_then(|a| {
            let url = a.browser_download_url.trim();
            if !url.starts_with("https://") || a.size == 0 {
                return None;
            }
            Some(AssetInfo {
                name: a.name.clone(),
                url: url.to_string(),
                size: a.size,
                digest: a.digest.clone().or_else(|| raw.digest.clone()),
            })
        });
    Ok(ReleaseInfo { version, asset })
}

// ----------------------------------------------------------------------
// Switches / decisions
// ----------------------------------------------------------------------

/// Busy means: a long recording runs or the player is open.
pub fn update_busy(long_recording: bool, in_player: bool) -> bool {
    long_recording || in_player
}

/// Start a download only when enabled (switch or manual request), an update
/// is available, and the user is not recording or in the player.
pub fn should_download(
    auto_download: bool,
    manual_request: bool,
    available: bool,
    busy: bool,
) -> bool {
    (auto_download || manual_request) && available && !busy
}

/// Start the installer only when allowed (switch or manual request), the
/// update is downloaded, and the user is not recording or in the player.
pub fn should_install(
    auto_install: bool,
    install_requested: bool,
    ready: bool,
    busy: bool,
) -> bool {
    (auto_install || install_requested) && ready && !busy
}

/// Status line in the settings section App.
pub fn status_text(
    phase: &UpdatePhase,
    auto_install: bool,
    install_requested: bool,
) -> String {
    match phase {
        UpdatePhase::Idle => "Not checked yet".to_string(),
        UpdatePhase::Checking => "Checking for updates…".to_string(),
        UpdatePhase::UpToDate => "Up to date".to_string(),
        UpdatePhase::Available { version } => format!("Update {version} available"),
        UpdatePhase::Downloading => "Downloading update…".to_string(),
        UpdatePhase::Ready { version } => {
            if auto_install || install_requested {
                "Update ready (installs when idle)".to_string()
            } else {
                format!("Update {version} ready")
            }
        }
        UpdatePhase::Failed => "Update failed. Try again later.".to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available { version: String },
    Downloading,
    Ready { version: String },
    Failed,
}

// ----------------------------------------------------------------------
// SHA-256 (no extra dependency)
// ----------------------------------------------------------------------

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for v in h {
        out.push_str(&format!("{v:08x}"));
    }
    out
}

/// Checks a digest string from the GitHub API (`sha256:<hex>`).
pub fn digest_matches(hex: &str, digest: &str) -> bool {
    let d = digest.trim();
    let want = match d.split_once(':') {
        Some((algo, rest)) if algo.eq_ignore_ascii_case("sha256") => rest,
        _ => return false,
    };
    want.eq_ignore_ascii_case(hex)
}

// ----------------------------------------------------------------------
// Download
// ----------------------------------------------------------------------

pub fn updates_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("saintclip").join("updates")
}

/// Downloads the installer into `dir`, replacing old files there. Checks the
/// declared size and the SHA-256 digest when the API provides one.
pub fn download_installer(avail: &AvailableUpdate, dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create update folder: {e}"))?;
    // Replace old update files.
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    let name = asset_name(&avail.version);
    let target = dir.join(&name);
    let part = dir.join(format!("{name}.part"));
    let _ = std::fs::remove_file(&part);
    let mut file = std::fs::File::create(&part).map_err(|e| format!("create file: {e}"))?;
    let res = http_get(&avail.url, avail.size.max(1) + 1, |chunk| {
        use std::io::Write;
        file.write_all(chunk).map_err(|e| format!("write file: {e}"))
    });
    drop(file);
    if let Err(e) = res {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    let size = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if avail.size > 0 && size != avail.size {
        let _ = std::fs::remove_file(&part);
        return Err(format!(
            "size mismatch: got {size} bytes, expected {} bytes",
            avail.size
        ));
    }
    if let Some(digest) = &avail.digest {
        let bytes = std::fs::read(&part).map_err(|e| format!("read downloaded file: {e}"))?;
        let hex = sha256_hex(&bytes);
        if !digest_matches(&hex, digest) {
            let _ = std::fs::remove_file(&part);
            return Err(format!("checksum mismatch (sha256 {hex}, expected {digest})"));
        }
    }
    if target.exists() {
        let _ = std::fs::remove_file(&target);
    }
    std::fs::rename(&part, &target).map_err(|e| format!("rename downloaded file: {e}"))?;
    Ok(target)
}

/// Fetches the latest release JSON and returns it.
pub fn fetch_latest_release() -> Result<String, String> {
    let mut body = Vec::new();
    http_get(RELEASES_URL, 1024 * 1024, |chunk| {
        body.extend_from_slice(chunk);
        Ok(())
    })?;
    String::from_utf8(body).map_err(|e| format!("release JSON is not UTF-8: {e}"))
}

// ----------------------------------------------------------------------
// WinHTTP
// ----------------------------------------------------------------------

#[cfg(windows)]
pub fn http_get(
    url: &str,
    max_bytes: u64,
    mut sink: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<u64, String> {
    use std::ffi::c_void;
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::*;

    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("unsupported URL (only https): {url}"))?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if host.is_empty() || host.contains('@') || host.contains(':') {
        return Err(format!("unsupported URL host: {url}"));
    }
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    unsafe fn close(h: *mut c_void) {
        if !h.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(h);
            }
        }
    }
    unsafe {
        let ua = wide(&format!("{USER_AGENT} (Windows)"));
        let session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen failed".to_string());
        }
        if let Err(e) = WinHttpSetTimeouts(session, 5000, 5000, 15000, 30000) {
            close(session);
            return Err(format!("WinHttpSetTimeouts failed: {e}"));
        }
        let whost = wide(host);
        let connect = WinHttpConnect(session, PCWSTR(whost.as_ptr()), 443u16, 0);
        if connect.is_null() {
            close(session);
            return Err("WinHttpConnect failed".to_string());
        }
        let wverb = wide("GET");
        let wpath = wide(path);
        let request = WinHttpOpenRequest(
            connect,
            PCWSTR(wverb.as_ptr()),
            PCWSTR(wpath.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if request.is_null() {
            close(connect);
            close(session);
            return Err("WinHttpOpenRequest failed".to_string());
        }
        let result = (|| -> Result<u64, String> {
            let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS.to_le_bytes();
            let _ = WinHttpSetOption(
                Some(request as *const c_void),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&policy),
            );
            if host.eq_ignore_ascii_case("api.github.com") {
                let accept: Vec<u16> =
                    "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n"
                        .encode_utf16()
                        .collect();
                // WINHTTP_ADDREQ_FLAG_REPLACE | WINHTTP_ADDREQ_FLAG_ADD
                let _ = WinHttpAddRequestHeaders(request, &accept, 0xA000_0000);
            }
            WinHttpSendRequest(request, None, None, 0, 0, 0)
                .map_err(|e| format!("WinHttpSendRequest failed: {e}"))?;
            WinHttpReceiveResponse(request, std::ptr::null_mut())
                .map_err(|e| format!("WinHttpReceiveResponse failed: {e}"))?;
            let mut status: u32 = 0;
            let mut len = std::mem::size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut c_void),
                &mut len,
                std::ptr::null_mut(),
            )
            .map_err(|e| format!("WinHttpQueryHeaders failed: {e}"))?;
            if status != 200 {
                return Err(format!("HTTP status {status}"));
            }
            let mut total: u64 = 0;
            let mut buf = [0u8; 16384];
            loop {
                let mut got: u32 = 0;
                WinHttpReadData(
                    request,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut got,
                )
                .map_err(|e| format!("WinHttpReadData failed: {e}"))?;
                if got == 0 {
                    break;
                }
                total += got as u64;
                if total > max_bytes {
                    return Err(format!("response too large (> {max_bytes} bytes)"));
                }
                sink(&buf[..got as usize])?;
            }
            Ok(total)
        })();
        close(request);
        close(connect);
        close(session);
        result
    }
}

#[cfg(not(windows))]
pub fn http_get(
    _url: &str,
    _max_bytes: u64,
    _sink: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<u64, String> {
    Err("updates need Windows (WinHTTP)".to_string())
}

#[cfg(not(windows))]
pub fn close_running_instance() -> bool {
    false
}

/// `saintclip.exe --exit`: asks the running instance to exit cleanly (same
/// path as the tray Exit) and waits until its process has ended. Used by the
/// installer before it replaces the exe.
#[cfg(windows)]
pub fn close_running_instance() -> bool {
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenMutexW, WaitForSingleObject, SYNCHRONIZATION_ACCESS_RIGHTS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
    const MUTEX: PCWSTR = w!("saintclip-single");
    const WM_EXIT_FOR_UPDATE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 6;
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("SaintclipMainWindow"), PCWSTR::null()) {
            if !hwnd.0.is_null() {
                let _ = PostMessageW(
                    hwnd,
                    WM_EXIT_FOR_UPDATE,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
        // Wait until the running process releases the single-instance mutex
        // (dropped by Windows when the process ends).
        let mut waited = false;
        for _ in 0..150 {
            // SYNCHRONIZE = 0x00100000.
            match OpenMutexW(SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000), false, MUTEX) {
                Ok(h) => {
                    let hr = WaitForSingleObject(h, 100);
                    let _ = CloseHandle(h);
                    if hr.0 == 0 || hr.0 == 0x80 {
                        waited = true;
                        break;
                    }
                }
                Err(_) => {
                    // No running instance (mutex is gone).
                    waited = true;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        waited
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare_is_semantic() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0", "0.9.9"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("0.1.0-beta", "0.1.0"));
        assert!(is_newer("0.1.0", "0.1.0-beta"));
        assert!(!is_newer("0.1.0-beta", "0.1.0-beta"));
        assert!(!is_newer("not-a-version", "0.1.0"));
        assert!(!is_newer("0.2.0", "not-a-version"));
        assert_eq!(
            parse_version("v0.2.0-beta+build5"),
            Some(Version {
                core: vec![0, 2, 0],
                prerelease: true
            })
        );
    }

    #[test]
    fn asset_selection_accepts_prerelease_tags_and_setup_suffix() {
        let json = r#"{
            "tag_name": "v9.9.9-test",
            "assets": [
                {"name": "saintclip-9.9.9-setup.zip", "browser_download_url": "https://example.invalid/x.zip", "size": 10},
                {"name": "saintclip-9.9.8-setup.exe", "browser_download_url": "https://example.invalid/old.exe", "size": 10},
                {"name": "saintclip-9.9.9-setup.exe", "browser_download_url": "https://github.com/a/b/releases/download/v9.9.9-test/saintclip-9.9.9-setup.exe", "size": 4321, "digest": "sha256:abcd"}
            ]
        }"#;
        let rel = parse_release(json).unwrap();
        assert_eq!(rel.version, "9.9.9-test");
        let asset = rel.asset.unwrap();
        assert_eq!(asset.name, "saintclip-9.9.9-setup.exe");
        assert_eq!(asset.size, 4321);
        assert_eq!(asset.digest.as_deref(), Some("sha256:abcd"));
        assert_eq!(asset_hint("9.9.9-test"), "saintclip-9.9.9-setup*.exe");

        let suffix = r#"{"tag_name":"v1.2.3-beta","assets":[{"name":"saintclip-1.2.3-setup-test.exe","browser_download_url":"https://example.invalid/x.exe","size":7}]}"#;
        let rel = parse_release(suffix).unwrap();
        assert_eq!(rel.asset.unwrap().name, "saintclip-1.2.3-setup-test.exe");

        let only_zip = r#"{"tag_name":"v9.9.9-test","assets":[{"name":"saintclip-9.9.9-setup.zip","browser_download_url":"https://example.invalid/x.zip","size":10}]}"#;
        assert!(parse_release(only_zip).unwrap().asset.is_none());
        let empty_size = r#"{"tag_name":"v9.9.9-test","assets":[{"name":"saintclip-9.9.9-setup.exe","browser_download_url":"https://example.invalid/x.exe","size":0}]}"#;
        assert!(parse_release(empty_size).unwrap().asset.is_none());
    }

    #[test]
    fn asset_selection_uses_exact_installer_name() {
        let json = r#"{
            "tag_name": "v0.2.0",
            "assets": [
                {"name": "saintclip-0.2.0-portable.zip", "browser_download_url": "https://example.invalid/x.zip", "size": 10},
                {"name": "saintclip-0.2.0-setup.exe", "browser_download_url": "https://github.com/a/b/releases/download/v0.2.0/saintclip-0.2.0-setup.exe", "size": 1234, "digest": "sha256:abcd"}
            ]
        }"#;
        let rel = parse_release(json).unwrap();
        assert_eq!(rel.version, "0.2.0");
        let asset = rel.asset.unwrap();
        assert_eq!(asset.name, "saintclip-0.2.0-setup.exe");
        assert_eq!(asset.size, 1234);
        assert_eq!(asset.digest.as_deref(), Some("sha256:abcd"));
    }

    #[test]
    fn asset_selection_rejects_bad_url_or_missing_asset() {
        let missing = r#"{"tag_name":"v0.3.0","assets":[{"name":"saintclip-0.3.0-setup.exe","browser_download_url":"http://insecure/x.exe","size":5}]}"#;
        let rel = parse_release(missing).unwrap();
        assert_eq!(rel.version, "0.3.0");
        assert!(rel.asset.is_none());
        assert!(parse_release("{}").is_err());
        assert!(parse_release(r#"{"tag_name":"vX","assets":[]}"#).is_err());
        assert_eq!(asset_name("0.2.0"), "saintclip-0.2.0-setup.exe");
    }

    #[test]
    fn switch_logic_respects_busy_and_requests() {
        // Download: switch or manual request, update present, not busy.
        assert!(should_download(true, false, true, false));
        assert!(should_download(false, true, true, false));
        assert!(!should_download(false, false, true, false));
        assert!(!should_download(true, false, false, false));
        assert!(!should_download(true, false, true, true));
        assert!(!should_download(false, true, true, true));
        // Install: switch or manual request, downloaded, not busy.
        assert!(should_install(true, false, true, false));
        assert!(should_install(false, true, true, false));
        assert!(!should_install(false, false, true, false));
        assert!(!should_install(true, false, false, false));
        assert!(!should_install(true, false, true, true));
        assert!(!should_install(false, true, true, true));
        assert!(update_busy(true, false));
        assert!(update_busy(false, true));
        assert!(!update_busy(false, false));
    }

    #[test]
    fn status_texts_match_ui() {
        let auto = true;
        assert_eq!(status_text(&UpdatePhase::UpToDate, auto, false), "Up to date");
        assert_eq!(
            status_text(
                &UpdatePhase::Available {
                    version: "0.2.0".into()
                },
                auto,
                false
            ),
            "Update 0.2.0 available"
        );
        assert_eq!(status_text(&UpdatePhase::Downloading, auto, false), "Downloading update…");
        assert_eq!(
            status_text(&UpdatePhase::Ready { version: "0.2.0".into() }, true, false),
            "Update ready (installs when idle)"
        );
        assert_eq!(
            status_text(&UpdatePhase::Ready { version: "0.2.0".into() }, false, false),
            "Update 0.2.0 ready"
        );
        assert_eq!(
            status_text(&UpdatePhase::Failed, auto, false),
            "Update failed. Try again later."
        );
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(digest_matches(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "sha256:BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
        ));
        assert!(!digest_matches(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "md5:abc"
        ));
    }
}
