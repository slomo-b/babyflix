//! On-the-fly FFmpeg remux to HLS for VOD playback.
//! Used for every movie/series so that: containers the webview cannot play (MKV, AVI, …) work,
//! audio codecs are normalised (e.g. DTS/AC3 -> AAC) and all audio tracks are selectable.
use anyhow::{anyhow, Result};
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::xtream::UA;

/// Static FFmpeg/FFprobe builds that are provisioned automatically when the system has
/// none. They are fetched straight from the upstream release at runtime, so BabyFlix
/// itself does not redistribute FFmpeg (which is GPL).
const FFMPEG_RELEASE: &str = "b6.1.1";

struct Session {
    child: Child,
    dir: PathBuf,
    key: String,
    last: Instant,
    /// Live sessions keep running while the user watches, so they may idle much
    /// longer than a VOD session without being reaped.
    live: bool,
    /// Source URL - reused by the subtitle extraction (W4), so it never has to
    /// open a second connection just to resolve the stream again.
    url: String,
    /// Source position this session starts at (`-ss`). Subtitle extraction uses
    /// the same offset, so the WebVTT cues stay aligned with the video.
    offset: f64,
    /// Audio track this session was started with (index into the probed list).
    audio: Option<usize>,
}

pub struct RemuxStart {
    pub token: String,
    pub duration: Option<f64>,
    pub streams: Value,
    /// What FFmpeg was actually told to do (copy vs transcode) and why.
    pub decision: Value,
    /// Source position (seconds) where this HLS starts. Non-zero after a seek
    /// beyond the already prepared range: the player adds it to its own
    /// timeline, so the film keeps its absolute time.
    pub offset: f64,
    /// Audio track FFmpeg was actually given (index into `streams.audio`).
    pub audio_index: Option<usize>,
}

pub struct Remux {
    root: PathBuf,
    /// Folder for auto-provisioned binaries (`<appdata>/bin`).
    bin_dir: PathBuf,
    ffmpeg: RwLock<Option<PathBuf>>,
    ffprobe: RwLock<Option<PathBuf>>,
    sessions: Mutex<HashMap<String, Session>>,
    keys: Mutex<HashMap<String, String>>,
    /// Decision of the most recently started session - surfaced as a diagnostic
    /// so a user can see why a stream was transcoded instead of copied.
    last_decision: RwLock<Option<Value>>,
    /// Recent probe results by input URL.
    ///
    /// The same file used to be probed twice per start (once for the audio-track
    /// list, once inside `start`). On a real film that was 6.7 s + 5.1 s before
    /// anything played; a hit makes the second one free.
    probe_cache: Mutex<HashMap<String, (Instant, Value)>>,
}

/// HTTP-only input options must not be passed for a local file - FFmpeg rejects
/// them for the file protocol ("Option user_agent not found").
fn is_remote(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// Where FFmpeg writes its warnings for the currently starting session.
///
/// One fixed file (not per session): it should outlive the session directory so a
/// film that stopped early can still be explained afterwards.
fn log_file() -> Stdio {
    let path = std::env::temp_dir().join("babyflix-ffmpeg.log");
    match std::fs::File::create(&path) {
        Ok(f) => Stdio::from(f),
        Err(_) => Stdio::null(),
    }
}

/// Only relevant on Windows: spawn child processes without a console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Remove the AppImage's bundled library/tool paths from the environment of a
/// child process.
///
/// The AppImage's AppRun hook prepends the AppImage's own `usr/lib` directories
/// to `LD_LIBRARY_PATH` (and `PATH` / `XDG_DATA_DIRS`). System programs started
/// from the app - `ffmpeg`, `ffprobe`, `xdg-open` - then pick up the bundled
/// (older, Ubuntu 22.04) libraries instead of the distribution's own ones and
/// die with "symbol lookup error". Measured on Omarchy/Arch: `/usr/bin/ffmpeg`
/// loaded the bundled `libcurl`/`nghttp2` and could not start at all, so no
/// movie or series played. Keep whatever the user had outside the bundle.
#[cfg(target_os = "linux")]
fn strip_appimage_paths(raw: &std::ffi::OsStr, appdir: Option<&Path>) -> Option<std::ffi::OsString> {
    let in_bundle = |p: &Path| {
        p.to_string_lossy().contains("/.mount_") || appdir.is_some_and(|a| p.starts_with(a))
    };
    let kept: Vec<PathBuf> = std::env::split_paths(raw)
        .filter(|p| !p.as_os_str().is_empty() && !in_bundle(p))
        .collect();
    if kept.is_empty() {
        None
    } else {
        std::env::join_paths(kept).ok()
    }
}

#[cfg(target_os = "linux")]
fn clean_appimage_env(cmd: &mut Command) {
    let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
    for var in ["LD_LIBRARY_PATH", "PATH", "XDG_DATA_DIRS"] {
        let Some(raw) = std::env::var_os(var) else { continue };
        match strip_appimage_paths(&raw, appdir.as_deref()) {
            Some(joined) => {
                cmd.env(var, joined);
            }
            None => {
                cmd.env_remove(var);
            }
        }
    }
    for var in [
        "APPDIR",
        "APPIMAGE",
        "ARGV0",
        "OWD",
        "GST_PLUGIN_PATH",
        "GST_PLUGIN_PATH_1_0",
        "GST_PLUGIN_SYSTEM_PATH",
        "GST_PLUGIN_SYSTEM_PATH_1_0",
        "GST_PLUGIN_SCANNER",
        "GST_PLUGIN_SCANNER_1_0",
        "GST_PTP_HELPER",
        "GST_PTP_HELPER_1_0",
        "GST_REGISTRY_REUSE_PLUGIN_SCANNER",
        "GTK_DATA_PREFIX",
        "GTK_EXE_PREFIX",
        "GTK_PATH",
        "GTK_IM_MODULE_FILE",
        "GDK_PIXBUF_MODULE_FILE",
        "GSETTINGS_SCHEMA_DIR",
        "GIO_MODULE_DIR",
        "GI_TYPELIB_PATH",
    ] {
        cmd.env_remove(var);
    }
}

/// Prepare a child process: no console window on Windows, no AppImage paths in
/// the environment on Linux.
pub(crate) fn hidden(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(target_os = "linux")]
    clean_appimage_env(cmd);
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = cmd;
}

/// Which parts of a stream FFmpeg may **copy** instead of re-encoding.
///
/// This is the single place holding the copy-vs-transcode policy. The codec
/// lists come from the webview's own probe (`/api/capabilities`), so the decision
/// follows what the platform can really decode instead of a fixed assumption -
/// e.g. AC-3/E-AC-3 can be copied on both macOS and Windows.
pub(crate) fn copy_actions(
    vcodec: &str,
    profile: Option<&str>,
    pix_fmt: Option<&str>,
    acodec: Option<&str>,
    caps: &DecodeCaps,
) -> (bool, bool) {
    // 10-bit video (HEVC Main 10, H.264 High 10) is offered by `isTypeSupported`
    // but does not render reliably in WebKit's MSE - it shows a black picture
    // while the audio runs. Always re-encode those to 8-bit H.264.
    let ten_bit = profile.map(|p| p.contains("10") || p.contains("12")).unwrap_or(false)
        || pix_fmt.map(|p| p.contains("10") || p.contains("12")).unwrap_or(false);
    // 10-bit is the *fallback* case: the caller may still decide to copy it because
    // H.265 Main 10 is decoded natively by the platform (measured: 76x realtime
    // versus 1.0x for a 4K re-encode). Only codecs the platform cannot decode at
    // all are rejected here.
    let _ = ten_bit;
    let video = caps.video.contains(codec_key(vcodec));
    // Audio goes back through hls.js in the remux playlist; it can demux some
    // codecs but the platform does not decode them (AC-3 in MSE is silent).
    let audio = acodec
        .is_some_and(|a| caps.audio.contains(codec_key(a)) && hls_js_compatible_audio(Some(a)));
    (video, audio)
}

/// Normalises FFmpeg codec names to the keys the webview probe uses.
fn codec_key(codec: &str) -> &str {
    match codec {
        "h265" => "hevc",
        "avc1" => "h264",
        other => other,
    }
}

/// Audio codecs hls.js can demux out of MPEG-TS.
///
/// The live remux feeds its playlist back into hls.js (not into the webview's
/// native player), and hls.js refuses AC-3/E-AC-3 in MPEG-TS with
/// "Unsupported EC-3 in M2TS" - even when the platform could decode it. For live
/// these have to be converted to AAC, otherwise the channel shows a spinner
/// forever. (Measured on SRF 1 HD, which carries E-AC-3.)
/// Can this audio track be copied into the remux untouched?
///
/// Two conditions: hls.js must be able to demux it, and the platform must decode it.
/// Multichannel AAC (7.1 = 8 channels) makes WebKit's audio SourceBuffer fail with
/// `bufferAppendingError` ("audio SourceBuffer error"), so anything above stereo is
/// converted to AAC stereo - measured with a 4K film carrying 8-channel AAC.
fn audio_copyable(codec: Option<&str>, channels: Option<i64>) -> bool {
    // Up to 5.1 (6 channels) appends fine in a real WKWebView; 7.1 (8 channels)
    // fails with "audio SourceBuffer error" (measured).
    hls_js_compatible_audio(codec) && channels.map(|c| c <= 6).unwrap_or(true)
}

fn hls_js_compatible_audio(codec: Option<&str>) -> bool {
    matches!(codec, Some("aac") | Some("mp3") | Some("opus") | Some("vorbis"))
}

/// What the running webview reported it can decode.
///
/// Built from the report the UI posts to `/api/capabilities` (see
/// `docs/PLAYER-RESEARCH.md`, workstream W1). A codec counts as supported when
/// MSE accepts it, because that is the path playback actually takes.
#[derive(Clone, Debug, Default)]
pub struct DecodeCaps {
    pub video: HashSet<String>,
    pub audio: HashSet<String>,
}

impl DecodeCaps {
    /// The policy used before the UI has reported, or when the report is
    /// unusable: copy H.264 and AAC/MP3 only - exactly what the app did before
    /// the probe existed, so a missing report can never make things worse.
    pub fn conservative() -> Self {
        DecodeCaps {
            video: HashSet::from(["h264".to_string()]),
            audio: HashSet::from(["aac".to_string(), "mp3".to_string()]),
        }
    }

    /// Parse the webview report. `None` when there is nothing usable in it -
    /// an empty report must never turn every codec into "transcode".
    pub fn from_report(report: &Value) -> Option<Self> {
        let obj = report.as_object()?;
        let group = |name: &str| -> HashSet<String> {
            obj.get(name)
                .and_then(|g| g.as_object())
                .map(|g| {
                    g.iter()
                        .filter(|(_, c)| c.get("mse").and_then(Value::as_bool).unwrap_or(false))
                        .map(|(k, _)| k.clone())
                        .collect()
                })
                .unwrap_or_default()
        };
        let video = group("video");
        let audio = group("audio");
        if video.is_empty() {
            return None;
        }
        Some(DecodeCaps { video, audio })
    }
}

/// File name of an executable on this platform (`ffmpeg` vs `ffmpeg.exe`).
fn exe_file(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Directories that ship together with the app itself (bundled FFmpeg / sidecar).
fn beside_app() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.to_path_buf());
            dirs.push(dir.join("bin"));
            dirs.push(dir.join("ffmpeg"));
            #[cfg(target_os = "macos")]
            if let Some(contents) = dir.parent() {
                // BabyFlix.app/Contents/{MacOS,Resources,Frameworks}
                dirs.push(contents.join("Resources"));
                dirs.push(contents.join("Resources").join("bin"));
                dirs.push(contents.join("Frameworks"));
            }
        }
    }
    dirs
}

/// Well-known install locations.
///
/// An app started from Finder (macOS) or Explorer (Windows) inherits a minimal PATH -
/// on macOS it is only `/usr/bin:/bin:/usr/sbin:/sbin`, so Homebrew's
/// `/opt/homebrew/bin` is invisible to a plain PATH lookup. That is why the app has to
/// look in the usual install directories itself.
fn well_known_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    {
        dirs.extend([
            PathBuf::from("/opt/homebrew/bin"), // Apple Silicon Homebrew
            PathBuf::from("/usr/local/bin"),    // Intel Homebrew
            PathBuf::from("/opt/local/bin"),    // MacPorts
            PathBuf::from("/usr/bin"),
        ]);
    }
    #[cfg(target_os = "linux")]
    {
        dirs.extend([
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
            PathBuf::from("/snap/bin"),
            PathBuf::from("/var/lib/flatpak/exports/bin"),
        ]);
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(&local).join("Microsoft").join("WinGet").join("Links"));
            dirs.push(PathBuf::from(&local).join("Programs").join("ffmpeg").join("bin"));
        }
        dirs.extend([
            PathBuf::from(r"C:\ffmpeg\bin"),
            PathBuf::from(r"C:\Program Files\ffmpeg\bin"),
        ]);
    }
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(&home).join("bin"));
        dirs.push(PathBuf::from(&home).join(".local").join("bin"));
    }
    dirs
}

fn from_env(env_var: &str, name: &str) -> Option<PathBuf> {
    let raw = std::env::var_os(env_var)?;
    let path = PathBuf::from(raw);
    if path.is_file() {
        return Some(path);
    }
    if path.is_dir() {
        let candidate = path.join(exe_file(name));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Look the binary up on PATH: `where` exists only on Windows, `which` on macOS/Linux.
/// The old implementation called `where` on every platform, which is why FFmpeg was
/// never found on macOS (and every movie/series failed to start there).
fn on_path(name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    const FINDER: &str = "where";
    #[cfg(not(windows))]
    const FINDER: &str = "which";

    let mut cmd = Command::new(FINDER);
    cmd.arg(name);
    hidden(&mut cmd);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| PathBuf::from(line.trim()))
        .find(|p| p.is_file())
}

/// Find `name` (ffmpeg / ffprobe):
/// 1. the env override (file *or* directory), 2. next to the app, 3. PATH, 4. usual dirs.
pub(crate) fn find_exe(name: &str, env_var: &str) -> Option<PathBuf> {
    let file = exe_file(name);
    if let Some(p) = from_env(env_var, name) {
        return Some(p);
    }
    for dir in beside_app() {
        let candidate = dir.join(&file);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(p) = on_path(&file) {
        return Some(p);
    }
    for dir in well_known_dirs() {
        let candidate = dir.join(&file);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Look for a previously auto-provisioned tool in `bin_dir`.
fn cached_bin(bin_dir: &Path, name: &str) -> Option<PathBuf> {
    let p = bin_dir.join(exe_file(name));
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

/// Upstream asset platform/arch tag for the current system.
fn asset_tag() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("win32-x64"),
        ("macos", "aarch64") => Some("darwin-arm64"),
        ("macos", "x86_64") => Some("darwin-x64"),
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        _ => None,
    }
}

/// Download a gzip-compressed static binary and install it (executable) at `dest`.
async fn download_gunzip(client: &reqwest::Client, url: &str, dest: &Path) -> Result<()> {
    let resp = client.get(url).send().await?;
    if !resp.status().is_success() {
        return Err(anyhow!("HTTP {}", resp.status()));
    }
    let bytes = resp.bytes().await?;
    // Decompress + write off the async runtime (large buffers, blocking I/O).
    let dest = dest.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut decoder = GzDecoder::new(&bytes[..]);
        let mut out = Vec::new();
        decoder.read_to_end(&mut out)?;
        if out.len() < 1_000_000 {
            return Err(anyhow!("downloaded file looks truncated ({} bytes)", out.len()));
        }
        let tmp = dest.with_extension("part");
        std::fs::write(&tmp, &out)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        }
        if dest.exists() {
            let _ = std::fs::remove_file(&dest);
        }
        std::fs::rename(&tmp, &dest)?;
        Ok(())
    })
    .await??;
    Ok(())
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn streams_from(v: &Value) -> Value {
    let mut audio = Vec::new();
    let mut video = Vec::new();
    let mut subtitle = Vec::new();
    if let Some(streams) = v.get("streams").and_then(|s| s.as_array()) {
        for s in streams {
            let ty = s.get("codec_type").and_then(|x| x.as_str()).unwrap_or("");
            let entry = serde_json::json!({
                "index": s.get("index").and_then(|x| x.as_i64()),
                "codec": s.get("codec_name").and_then(|x| x.as_str()),
                "lang": s.get("tags").and_then(|t| t.get("language")).and_then(|x| x.as_str()),
                "title": s.get("tags").and_then(|t| t.get("title")).and_then(|x| x.as_str()),
                "profile": s.get("profile").and_then(|x| x.as_str()),
                "pix_fmt": s.get("pix_fmt").and_then(|x| x.as_str()),
                "channels": s.get("channels").and_then(|x| x.as_i64()),
                "width": s.get("width").and_then(|x| x.as_i64()),
                "height": s.get("height").and_then(|x| x.as_i64()),
            });
            match ty {
                "audio" => audio.push(entry),
                "video" => video.push(entry),
                "subtitle" => subtitle.push(entry),
                _ => {}
            }
        }
    }
    serde_json::json!({ "audio": audio, "video": video, "subtitle": subtitle })
}

fn duration_of(v: &Value) -> Option<f64> {
    v.get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| d.as_str())
        .and_then(|s| s.trim().parse::<f64>().ok())
}

/// Audio track that matches a language code, if the file names one.
///
/// Picking it here saves the UI a separate probe just to preselect German. FFmpeg
/// reports ISO 639-2 codes, so "de" has to look for "ger"/"deu" as well.
fn pick_audio(streams: &Value, lang: &str) -> Option<usize> {
    let want: String = lang.trim().to_lowercase().chars().take(2).collect();
    if want.len() < 2 {
        return None;
    }
    let aliases: &[&str] = match want.as_str() {
        "de" => &["de", "ger", "deu"],
        "en" => &["en", "eng"],
        "fr" => &["fr", "fre", "fra"],
        "es" => &["es", "spa"],
        "it" => &["it", "ita"],
        _ => &[],
    };
    let matches = |l: &str| {
        let l = l.to_lowercase();
        if aliases.iter().any(|a| l.starts_with(a)) {
            return true;
        }
        aliases.is_empty() && l.starts_with(&want)
    };
    let audio = streams["audio"].as_array()?;
    if let Some(i) = audio.iter().position(|a| a["lang"].as_str().map(matches).unwrap_or(false)) {
        return Some(i);
    }
    // Many files carry no language tag at all, only a title like "German DTS".
    let needles: &[&str] = match want.as_str() {
        "de" => &["german", "deutsch"],
        "en" => &["english", "englisch"],
        _ => &[],
    };
    if needles.is_empty() {
        return None;
    }
    audio.iter().position(|a| {
        a["title"]
            .as_str()
            .map(|t| {
                let t = t.to_lowercase();
                needles.iter().any(|n| t.contains(n))
            })
            .unwrap_or(false)
    })
}

fn stream_codec(list: &Value, idx: usize) -> Option<String> {
    list.as_array()?
        .get(idx)?
        .get("codec")?
        .as_str()
        .map(|s| s.to_lowercase())
}

impl Remux {
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        // Session folders are normally removed when a session ends; after a crash
        // or an app that was quit while preparing, they stay behind (51 GB in one
        // installation). At construction no session can exist yet, so all of them
        // are stale.
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        let bin_dir = root
            .parent()
            .map(|p| p.join("bin"))
            .unwrap_or_else(|| root.join("bin"));
        let _ = std::fs::create_dir_all(&bin_dir);
        // Prefer a previously auto-provisioned binary, then any system install.
        let ffmpeg = cached_bin(&bin_dir, "ffmpeg").or_else(|| find_exe("ffmpeg", "BABYFLIX_FFMPEG"));
        let ffprobe = cached_bin(&bin_dir, "ffprobe").or_else(|| find_exe("ffprobe", "BABYFLIX_FFPROBE"));
        match (&ffmpeg, &ffprobe) {
            (Some(f), Some(p)) => {
                eprintln!("[babyflix] ffmpeg: {} | ffprobe: {}", f.display(), p.display())
            }
            _ => eprintln!("[babyflix] FFmpeg not found yet - will be provisioned automatically"),
        }
        Remux {
            root,
            bin_dir,
            ffmpeg: RwLock::new(ffmpeg),
            ffprobe: RwLock::new(ffprobe),
            sessions: Mutex::new(HashMap::new()),
            keys: Mutex::new(HashMap::new()),
            last_decision: RwLock::new(None),
            probe_cache: Mutex::new(HashMap::new()),
        }
    }

    /// Path of the FFmpeg binary in use (surfaced by `/api/health` for diagnostics).
    pub fn ffmpeg_path(&self) -> Option<String> {
        self.ffmpeg.read().unwrap().as_ref().map(|p| p.display().to_string())
    }

    /// Path of the FFprobe binary in use (surfaced by `/api/health` for diagnostics).
    pub fn ffprobe_path(&self) -> Option<String> {
        self.ffprobe.read().unwrap().as_ref().map(|p| p.display().to_string())
    }

    pub fn available(&self) -> bool {
        self.ffmpeg.read().unwrap().is_some()
    }

    fn ffmpeg_bin(&self) -> Option<PathBuf> {
        self.ffmpeg.read().unwrap().clone()
    }

    /// Download and install FFmpeg/FFprobe into `bin_dir` if none is available (system
    /// install or a previous download). Returns immediately when nothing needs doing.
    pub async fn ensure_binaries(&self, client: &reqwest::Client) {
        let Some(tag) = asset_tag() else {
            eprintln!(
                "[babyflix] no prebuilt FFmpeg for {}/{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            );
            return;
        };
        for (tool, slot) in [("ffmpeg", &self.ffmpeg), ("ffprobe", &self.ffprobe)] {
            if slot.read().unwrap().is_some() {
                continue;
            }
            if let Some(p) = cached_bin(&self.bin_dir, tool) {
                *slot.write().unwrap() = Some(p);
                continue;
            }
            let url = format!(
                "https://github.com/eugeneware/ffmpeg-static/releases/download/{FFMPEG_RELEASE}/{tool}-{tag}.gz"
            );
            let dest = self.bin_dir.join(exe_file(tool));
            match download_gunzip(client, &url, &dest).await {
                Ok(()) => {
                    eprintln!("[babyflix] provisioned {tool}: {}", dest.display());
                    *slot.write().unwrap() = Some(dest);
                }
                Err(e) => {
                    // Most likely offline; skip the second tool as well.
                    eprintln!("[babyflix] could not provision {tool}: {e}");
                    return;
                }
            }
        }
    }

    /// Runs a command and gives up after `secs`.
    ///
    /// `Command::output()` alone can block forever on a stalled stream - exactly
    /// what a slow live channel does - and with it the whole request that started
    /// playback.
    fn output_with_timeout(cmd: &mut Command, secs: u64) -> Option<std::process::Output> {
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            match child.try_wait().ok()? {
                Some(status) => {
                    let mut stdout = Vec::new();
                    if let Some(mut pipe) = child.stdout.take() {
                        let _ = pipe.read_to_end(&mut stdout);
                    }
                    return Some(std::process::Output {
                        status,
                        stdout,
                        stderr: Vec::new(),
                    });
                }
                None if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    fn probe_json(&self, url: &str, live: bool) -> Option<Value> {
        // Probing costs seconds on a remote file, and the player asks twice (audio
        // tracks, then the remux). Five minutes is long enough for a session and
        // short enough that a replaced file is picked up again.
        let cache_key = format!("{live}|{url}");
        if let Some((at, v)) = self.probe_cache.lock().unwrap().get(&cache_key) {
            if at.elapsed() < Duration::from_secs(300) {
                return Some(v.clone());
            }
        }
        let ffprobe = self.ffprobe.read().unwrap().clone()?;
        let mut cmd = Command::new(ffprobe);
        cmd.arg("-v")
            .arg("error")
            .arg("-show_streams")
            .arg("-show_format")
            .arg("-of")
            .arg("json");
        if live {
            // A live stream never ends, so ffprobe would keep reading. A small
            // probe window plus a hard timeout keeps the start fast; if it gives
            // up, the conservative copy policy applies instead.
            cmd.args(["-probesize", "2000000", "-analyzeduration", "2000000"]);
        }
        if is_remote(url) {
            cmd.arg("-user_agent").arg(UA);
        }
        cmd.arg(url);
        hidden(&mut cmd);
        let out = Self::output_with_timeout(&mut cmd, if live { 6 } else { 20 })?;
        if !out.status.success() {
            return None;
        }
        let parsed: Option<Value> = serde_json::from_slice(&out.stdout).ok();
        if let Some(v) = &parsed {
            let mut cache = self.probe_cache.lock().unwrap();
            cache.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(300));
            cache.insert(cache_key, (Instant::now(), v.clone()));
        }
        parsed
    }

    pub fn probe_streams(&self, url: &str, live: bool) -> Result<Value> {
        let v = self.probe_json(url, live).ok_or_else(|| anyhow!("ffprobe failed"))?;
        let mut out = streams_from(&v);
        out["duration"] = serde_json::json!(duration_of(&v));
        Ok(out)
    }

    /// Start (or reuse) a remux session; returns the token, duration and stream info.
    ///
    /// `seek` restarts the FFmpeg input at that source second - the only way to
    /// reach a position the already prepared playlist does not cover yet. The
    /// resulting HLS starts at 0, so `offset` tells the player where that is in
    /// the film.
    pub fn start(
        &self,
        key: &str,
        url: &str,
        audio: Option<usize>,
        lang: Option<&str>,
        caps: &DecodeCaps,
        live: bool,
        seek: Option<f64>,
        force_transcode: bool,
    ) -> Result<RemuxStart> {
        let offset = seek.filter(|t| *t > 1.0).unwrap_or(0.0);
        let ffmpeg = self.ffmpeg_bin().ok_or_else(|| anyhow!("ffmpeg not found"))?;

        // Reuse an existing session for the exact key.
        {
            let keys = self.keys.lock().unwrap();
            if let Some(tok) = keys.get(key) {
                let mut s = self.sessions.lock().unwrap();
                if let Some(sess) = s.get_mut(tok) {
                    sess.last = Instant::now();
                    let tok2 = tok.clone();
                    let offset = sess.offset;
                    let sess_audio = sess.audio;
                    drop(s);
                    let info = self.probe_json(url, live);
                    let streams = info
                        .as_ref()
                        .map(streams_from)
                        .unwrap_or_else(|| serde_json::json!({"audio":[],"video":[],"subtitle":[]}));
                    let duration = info.as_ref().and_then(duration_of);
                    // The session was started with this exact key, so the recorded
                    // decision applies to it.
                    let decision = self
                        .last_decision
                        .read()
                        .unwrap()
                        .clone()
                        .unwrap_or(Value::Null);
                    let audio_index = sess_audio;
                    return Ok(RemuxStart {
                        token: tok2, duration, streams, decision, offset, audio_index,
                    });
                }
            }
        }

        // Stop other sessions for the same media (e.g. a different audio track).
        let media_prefix = {
            let parts: Vec<&str> = key.split(':').collect();
            if parts.len() >= 2 {
                format!("{}:{}:", parts[0], parts[1])
            } else {
                key.to_string()
            }
        };
        let stale: Vec<String> = {
            let s = self.sessions.lock().unwrap();
            s.iter()
                .filter(|(_, v)| v.key.starts_with(&media_prefix))
                .map(|(k, _)| k.clone())
                .collect()
        };
        for t in stale {
            self.stop(&t);
        }

        let info = self.probe_json(url, live);
        let streams = info
            .as_ref()
            .map(streams_from)
            .unwrap_or_else(|| serde_json::json!({"audio":[],"video":[],"subtitle":[]}));
        let duration = if live {
            // A live stream has no meaningful duration; the UI hides the timeline.
            None
        } else {
            info.as_ref().and_then(duration_of)
        };
        // A stored position at or beyond the end (wrong metadata from the panel, a
        // different cut of the episode) would make FFmpeg output nothing: the
        // player stalls immediately and the episode looks finished. Start over.
        let offset = match duration {
            Some(d) if offset > 0.0 && offset >= d - 2.0 => 0.0,
            _ => offset,
        };
        let vcodec = stream_codec(&streams["video"], 0).unwrap_or_else(|| "h264".into());
        // No explicit choice? Take the track matching the UI language - the probe
        // for it already happened above, so this replaces a second full probe.
        let audio_index = audio.or_else(|| lang.and_then(|l| pick_audio(&streams, l)));
        let acodec = audio_index.and_then(|i| stream_codec(&streams["audio"], i));

        // What FFmpeg will be told to do. Recorded for diagnostics: without a test
        // provider this is the only way to see whether a stream was copied or
        // re-encoded - and which codec forced the re-encode.
        let vprofile = streams["video"]
            .get(0)
            .and_then(|v| v.get("profile"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let vpix = streams["video"]
            .get(0)
            .and_then(|v| v.get("pix_fmt"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let achannels = streams["audio"]
            .get(audio_index.unwrap_or(0))
            .and_then(|a| a.get("channels"))
            .and_then(|c| c.as_i64());
        let (video_copy, audio_copy) = copy_actions(
            &vcodec,
            vprofile.as_deref(),
            vpix.as_deref(),
            acodec.as_deref(),
            caps,
        );
        let audio_copy = audio_copy && audio_copyable(acodec.as_deref(), achannels);
        // Fallback path: the player asks for a re-encode when a copied stream does
        // not start (some Macs/GPUs refuse 10-bit HEVC in MSE).
        let video_copy = video_copy && !force_transcode;
        let decision = json!({
            "key": key,
            "video_codec": vcodec,
            "video_profile": vprofile,
            "video": if video_copy { "copy" } else { "transcode" },
            "audio_codec": acodec,
            "audio_channels": achannels,
            "audio": if audio_copy { "copy" } else { "transcode" },
            "segments": "mpegts",
            "probed": !caps.video.is_empty(),
            "forced_transcode": force_transcode,
        });
        *self.last_decision.write().unwrap() = Some(decision.clone());

        let token = format!("{:x}{:x}", std::process::id(), now_nanos());
        let dir = self.root.join(&token);
        std::fs::create_dir_all(&dir)?;

        let mut cmd = Command::new(&ffmpeg);
        cmd.arg("-hide_banner")
            .arg("-loglevel")
            .arg("warning")
            .arg("-nostdin");
        if is_remote(url) {
            cmd.arg("-user_agent")
                .arg(UA)
                // Panels close HTTP connections mid-file. FFmpeg then treats it as
                // a normal end of input and stops - the film "ends" after a few
                // minutes and the player has to prepare everything again (visible
                // as a 2-3 s black screen). With reconnect it reopens and
                // continues where it stopped.
                .args([
                    "-reconnect",
                    "1",
                    "-reconnect_streamed",
                    "1",
                    "-reconnect_on_network_error",
                    "1",
                    "-reconnect_delay_max",
                    "5",
                    // A connection that dies without a close still has to be given up on.
                    "-rw_timeout",
                    "15000000",
                ]);
        }
        if offset > 0.0 {
            // Input seek: FFmpeg jumps inside the source instead of reading up to
            // there, which is what makes an arbitrary jump immediate.
            cmd.arg("-ss").arg(format!("{offset:.3}"));
        }
        // `?` makes a mapping optional: a file whose probe found no audio (or a
        // film without any) used to abort FFmpeg with "exit status 8" instead of
        // playing the picture.
        cmd.arg("-i").arg(url).arg("-map").arg("0:v:0?");
        if let Some(i) = audio_index {
            cmd.arg("-map").arg(format!("0:a:{i}?"));
        }
        if video_copy {
            cmd.arg("-c:v").arg("copy");
        } else {
            // 4K 10-bit decoding is what costs the time; the encoder follows the
            // measured budget: 4K H.264 runs at ~1.0x realtime (stutters), 1080p
            // with ultrafast at 2.3x (smooth). So a re-encode caps at 1080p.
            let width = streams["video"]
                .get(0)
                .and_then(|v| v.get("width"))
                .and_then(|w| w.as_i64())
                .unwrap_or(1920);
            if width > 1920 {
                cmd.args(["-vf", "scale=1920:-2"]);
            }
            cmd.args([
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "20",
                "-pix_fmt",
                "yuv420p",
            ]);
        }
        if audio_copy {
            cmd.arg("-c:a").arg("copy");
        } else {
            // Keep the source layout (up to 5.1) and a bitrate that does not throw
            // quality away. 7.1 is folded to 5.1 because 8 channels break the
            // player's audio buffer.
            let channels = achannels.unwrap_or(2).clamp(1, 6);
            let rate = match channels {
                1 => "128k",
                2 => "320k",
                _ => "640k",
            };
            cmd.arg("-c:a").arg("aac");
            cmd.arg("-ac").arg(channels.to_string());
            cmd.arg("-b:a").arg(rate);
        }
        // WebKit's MSE only recognises the `hvc1` sample entry; FFmpeg writes
        // `hev1` by default, which appends fine but never renders (black picture,
        // spinner). This was the reason HEVC films needed the slow fallback.
        if matches!(vcodec.as_str(), "hevc" | "h265") {
            cmd.args(["-tag:v", "hvc1"]);
        }
        cmd.arg("-sn");
        if live {
            // Live has no end: a rolling window instead of an event playlist, and
            // old segments are deleted so a long session cannot fill the disk.
            cmd.args([
                "-f",
                "hls",
                "-hls_time",
                "2",
                "-hls_list_size",
                "6",
                "-hls_segment_type",
                "mpegts",
                "-hls_flags",
                "delete_segments+omit_endlist+temp_file",
            ]);
        } else {
            cmd.args([
                "-f",
                "hls",
                "-hls_time",
                "4",
                "-hls_playlist_type",
                "event",
                "-hls_segment_type",
                "mpegts",
                "-hls_flags",
                "independent_segments+temp_file",
            ]);
        }
        cmd.arg("-hls_segment_filename")
            .arg(dir.join("seg_%05d.ts"))
            .arg(dir.join("index.m3u8"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            // Keep the last run's messages: without them a preparation that stops
            // early leaves no trace at all.
            .stderr(log_file());
        hidden(&mut cmd);
        let child = cmd.spawn().map_err(|e| anyhow!("ffmpeg spawn failed: {e}"))?;

        self.sessions.lock().unwrap().insert(
            token.clone(),
            Session {
                child,
                dir,
                key: key.to_string(),
                last: Instant::now(),
                live,
                url: url.to_string(),
                offset,
                audio: audio_index,
            },
        );
        self.keys.lock().unwrap().insert(key.to_string(), token.clone());
        Ok(RemuxStart { token, duration, streams, decision, offset, audio_index })
    }

    /// Decision of the most recently started session (`copy` vs `transcode`).
    pub fn last_decision(&self) -> Option<Value> {
        self.last_decision.read().unwrap().clone()
    }

    /// Has this session's FFmpeg process already ended? Returns a short reason
    /// with its exit status, so callers can fail fast instead of waiting for
    /// segments that will never be written.
    pub fn ended(&self, token: &str) -> Option<String> {
        let mut sessions = self.sessions.lock().unwrap();
        let session = sessions.get_mut(token)?;
        match session.child.try_wait() {
            Ok(Some(status)) => Some(format!("FFmpeg beendet ({status})")),
            _ => None,
        }
    }

    pub fn touch(&self, token: &str) {
        if let Some(s) = self.sessions.lock().unwrap().get_mut(token) {
            s.last = Instant::now();
        }
    }

    pub fn dir(&self, token: &str) -> Option<PathBuf> {
        self.sessions.lock().unwrap().get(token).map(|s| s.dir.clone())
    }

    pub fn stop(&self, token: &str) {
        let removed = self.sessions.lock().unwrap().remove(token);
        if let Some(mut s) = removed {
            let _ = s.child.kill();
            let _ = std::fs::remove_dir_all(&s.dir);
        }
        self.keys.lock().unwrap().retain(|_, v| v != token);
    }

    /// Kill sessions that sat idle for a long time.
    ///
    /// Pausing is the normal case, not an abandoned session: at 120 s a five
    /// minute pause destroyed the preparation and the film could not be resumed.
    /// Both kinds now get half an hour; the player also pings while paused.
    pub fn reap(&self) {
        let now = Instant::now();
        let dead: Vec<String> = {
            let s = self.sessions.lock().unwrap();
            s.iter()
                .filter(|(_, v)| {
                    let limit = if v.live { 3600 } else { 1800 };
                    now.duration_since(v.last) > Duration::from_secs(limit)
                })
                .map(|(k, _)| k.clone())
                .collect()
        };
        for t in dead {
            self.stop(&t);
        }
    }
}

/// One subtitle track extracted next to a running session's segments.
pub struct SubTrack {
    pub index: usize,
    pub file: String,
}

impl Remux {
    /// Extract the given subtitle streams of a running session to WebVTT.
    ///
    /// This is a **second** FFmpeg run and therefore a second upstream connection -
    /// the deliberate trade-off of variant A in `docs/PLAYER-RESEARCH.md`:
    /// complete subtitles right away, instead of a WebVTT that only fills up as
    /// the film plays. If it fails, playback simply continues without subtitles.
    ///
    /// Blocking - call it from `spawn_blocking`.
    pub fn extract_subs(&self, token: &str, indices: &[usize]) -> Result<Vec<SubTrack>> {
        if indices.is_empty() {
            return Ok(Vec::new());
        }
        let (dir, url, offset) = {
            let sessions = self.sessions.lock().unwrap();
            let s = sessions
                .get(token)
                .ok_or_else(|| anyhow!("no running session for this token"))?;
            (s.dir.clone(), s.url.clone(), s.offset)
        };
        let ffmpeg = self.ffmpeg_bin().ok_or_else(|| anyhow!("ffmpeg not found"))?;

        let mut tracks = Vec::with_capacity(indices.len());
        let mut cmd = Command::new(&ffmpeg);
        cmd.arg("-hide_banner")
            .arg("-loglevel")
            .arg("error")
            .arg("-nostdin")
            .arg("-y")
            .arg("-user_agent")
            .arg(UA);
        if offset > 0.0 {
            // Same offset as the video session, so the cues keep their place.
            cmd.arg("-ss").arg(format!("{offset:.3}"));
        }
        cmd.arg("-i")
            .arg(&url);
        for &i in indices {
            let file = format!("sub_{i}.vtt");
            cmd.arg("-map")
                .arg(format!("0:s:{i}"))
                .arg("-c:s")
                .arg("webvtt")
                .arg("-f")
                .arg("webvtt")
                .arg(dir.join(&file));
            tracks.push(SubTrack { index: i, file });
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        hidden(&mut cmd);

        let status = cmd
            .status()
            .map_err(|e| anyhow!("ffmpeg subtitle run failed: {e}"))?;
        if !status.success() {
            return Err(anyhow!("ffmpeg could not extract subtitles"));
        }
        Ok(tracks)
    }
}

#[cfg(test)]
mod tests {
    use super::{copy_actions, pick_audio, DecodeCaps};
    use serde_json::{json, Value};

    /// Before any probe: exactly the policy the app used to hard-code, so a
    /// missing report can never make playback worse.
    #[test]
    fn without_a_probe_only_h264_and_aac_mp3_are_copied() {
        let caps = DecodeCaps::conservative();
        assert_eq!(copy_actions("h264", None, None, Some("aac"), &caps), (true, true));
        assert_eq!(copy_actions("h264", None, None, Some("mp3"), &caps), (true, true));
        assert_eq!(copy_actions("h264", None, None, Some("ac3"), &caps), (true, false));
        assert_eq!(copy_actions("hevc", None, None, Some("aac"), &caps), (false, true));
        assert_eq!(copy_actions("hevc", None, None, Some("ac3"), &caps), (false, false));
        // No audio stream at all: nothing to copy.
        assert_eq!(copy_actions("h264", None, None, None, &caps), (true, false));
    }

    /// The probe is what unlocks copying AC-3/E-AC-3 and HEVC.
    #[test]
    fn a_probe_widens_what_is_copied() {
        let caps = DecodeCaps::from_report(&json!({
            "video": { "h264": { "mse": true }, "hevc": { "mse": true }, "av1": { "mse": false } },
            "audio": { "aac": { "mse": true }, "ac3": { "mse": true }, "dts": { "mse": false } }
        }))
        .expect("report is usable");
        // Video: the probe unlocks HEVC.
        assert_eq!(copy_actions("hevc", None, None, Some("aac"), &caps), (true, true));
        assert_eq!(copy_actions("av1", None, None, Some("aac"), &caps), (false, true));
        // Audio: AC-3/E-AC-3/DTS are never copied, even when the probe claims they
        // can be decoded - in MSE the picture plays without sound.
        assert_eq!(copy_actions("hevc", None, None, Some("ac3"), &caps), (true, false));
        assert_eq!(copy_actions("h264", None, None, Some("dts"), &caps), (true, false));
        // Alias: FFmpeg says h265 where the probe says hevc.
        assert_eq!(copy_actions("h265", None, None, Some("eac3"), &caps), (true, false));
    }

    /// The remux picks the audio track itself, so the UI no longer has to probe the
    /// file a second time just to preselect German.
    #[test]
    fn audio_track_is_picked_by_language_with_a_title_fallback() {
        let tagged = json!({
            "audio": [
                { "lang": "eng", "title": "English DTS" },
                { "lang": "ger", "title": "Deutsch AC3" }
            ]
        });
        assert_eq!(pick_audio(&tagged, "de"), Some(1));
        assert_eq!(pick_audio(&tagged, "en"), Some(0));
        assert_eq!(pick_audio(&tagged, "fr"), None);

        // No language tags at all - only the title says what it is.
        let untagged = json!({
            "audio": [
                { "lang": null, "title": "English" },
                { "lang": null, "title": "German DTS-HD" }
            ]
        });
        assert_eq!(pick_audio(&untagged, "de"), Some(1));
        assert_eq!(pick_audio(&untagged, "xx"), None);
    }

    /// An unusable report must not cause blanket transcoding.
    #[test]
    fn an_empty_report_is_ignored() {
        assert!(DecodeCaps::from_report(&Value::Null).is_none());
        assert!(DecodeCaps::from_report(&json!({})).is_none());
        assert!(DecodeCaps::from_report(&json!({ "video": {}, "audio": {} })).is_none());
    }

    /// The live remux playlist is read by hls.js again, and hls.js cannot demux
    /// AC-3/E-AC-3 out of MPEG-TS ("Unsupported EC-3 in M2TS"), even when the
    /// webview says it could decode them. Those must become AAC for live.
    #[test]
    fn live_audio_that_hls_js_cannot_demux_is_transcoded() {
        use super::hls_js_compatible_audio;
        assert!(hls_js_compatible_audio(Some("aac")));
        assert!(hls_js_compatible_audio(Some("mp3")));
        assert!(!hls_js_compatible_audio(Some("eac3")));
        assert!(!hls_js_compatible_audio(Some("ac3")));
        assert!(!hls_js_compatible_audio(None));

        // Even with a full probe, AC-3/E-AC-3 is never copied: the platform reports
        // MSE support but plays no sound.
        let caps = DecodeCaps::from_report(&json!({
            "video": { "h264": { "mse": true } },
            "audio": { "aac": { "mse": true }, "ac3": { "mse": true }, "eac3": { "mse": true } }
        }))
        .expect("report is usable");
        assert_eq!(
            copy_actions("h264", None, None, Some("eac3"), &caps),
            (true, false)
        );
        assert!(!hls_js_compatible_audio(Some("eac3")));
    }

    /// System programs started from the AppImage must not inherit the bundled
    /// library paths, or the distro's ffmpeg/ffprobe dies with a symbol error.
    #[cfg(target_os = "linux")]
    #[test]
    fn appimage_paths_are_removed_from_child_environment() {
        use std::ffi::OsStr;
        use std::path::Path;
        let raw = OsStr::new("/tmp/.mount_BabyFl123/usr/lib:/usr/lib:/home/u/lib:/tmp/.mount_BabyFl123/bin");
        let kept = super::strip_appimage_paths(raw, Some(Path::new("/tmp/.mount_BabyFl123"))).unwrap();
        assert_eq!(kept.to_string_lossy(), "/usr/lib:/home/u/lib");
        // Extracted AppDir: the path is recognised via APPDIR even without ".mount_".
        let raw = OsStr::new("/opt/BabyFlix/usr/lib:/usr/lib");
        let kept = super::strip_appimage_paths(raw, Some(Path::new("/opt/BabyFlix"))).unwrap();
        assert_eq!(kept.to_string_lossy(), "/usr/lib");
        // Nothing left: the variable has to be removed, not set to "".
        assert!(super::strip_appimage_paths(
            OsStr::new("/tmp/.mount_X/lib"),
            Some(Path::new("/tmp/.mount_X"))
        )
        .is_none());
    }

    /// 7.1 (8 channels) kills WebKit's audio SourceBuffer; 5.1 (6) is fine, so
    /// surround is kept instead of collapsing everything to stereo.
    #[test]
    fn audio_up_to_51_is_kept() {
        use super::audio_copyable;
        assert!(audio_copyable(Some("aac"), Some(2)));
        assert!(audio_copyable(Some("aac"), Some(6)));
        assert!(!audio_copyable(Some("aac"), Some(8)));
        assert!(audio_copyable(Some("aac"), None));
        assert!(!audio_copyable(Some("ac3"), Some(2)));
    }

    /// 10-bit video is copied: the platform decodes HEVC Main 10 natively (measured
    /// 76x realtime) while a 4K re-encode runs at 1.0x and stutters. The player can
    /// still force the re-encode through the `transcode` flag when needed.
    #[test]
    fn ten_bit_video_is_copied_by_default() {
        let caps = DecodeCaps::from_report(&json!({
            "video": { "hevc": { "mse": true }, "h264": { "mse": true } },
            "audio": { "aac": { "mse": true } }
        }))
        .expect("report is usable");
        assert_eq!(
            copy_actions("hevc", Some("Main 10"), Some("yuv420p10le"), Some("aac"), &caps),
            (true, true)
        );
        assert_eq!(
            copy_actions("hevc", Some("Main"), Some("yuv420p"), Some("aac"), &caps),
            (true, true)
        );
        assert_eq!(
            copy_actions("h264", Some("High 10"), Some("yuv420p10le"), Some("aac"), &caps),
            (true, true)
        );
    }
}
