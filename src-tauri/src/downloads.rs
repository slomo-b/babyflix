//! Downloads of films and episodes for offline playback.
//!
//! The provider's file is stored as delivered - no re-encoding, so a download is
//! as fast as the connection allows and nothing changes in quality. One folder per
//! item, plus an `index.json` so the list survives a restart. Playback then runs
//! through the normal remux path with a local file as input (see `remux.rs`).

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

/// Ab dieser Groesse lohnt sich das Aufteilen; darunter ist eine Verbindung schneller.
const PARALLEL_FROM: u64 = 16 * 1024 * 1024;
/// Mehr Verbindungen bringen kaum mehr (gemessen: 1 -> 1,6 MB/s, 4 -> 10,3 MB/s).
const PARALLEL_PARTS: u64 = 4;

/// One downloaded (or downloading) item, as shown in the UI.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DownloadInfo {
    /// Stable id: `<kind>-<source id>` (e.g. `movie-351626`).
    pub id: String,
    /// Source kind: `movie` or `series`.
    pub kind: String,
    /// Id at the provider (film id or episode id).
    pub source_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub poster: Option<String>,
    /// Series id, so the player can continue with the next episode.
    pub series_id: Option<String>,
    /// Staffel/Nummer, damit die Oberfläche Folgen einer Serie gruppieren kann.
    #[serde(default)]
    pub season: Option<i64>,
    #[serde(default)]
    pub episode: Option<i64>,
    pub ext: String,
    pub total: u64,
    pub done: u64,
    /// `running` | `done` | `stopped` | `error`
    pub state: String,
    pub error: Option<String>,
    /// File name inside the item folder (only when `done`).
    pub file: Option<String>,
    #[serde(default)]
    pub created: u64,
}

/// How many downloads may run at the same time. More would fight over the
/// provider's connections and the disk; the rest waits in the queue.
const MAX_ACTIVE: usize = 3;

pub struct Downloads {
    root: PathBuf,
    items: Mutex<Vec<DownloadInfo>>,
    cancel: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Slots for active transfers; queued entries wait here.
    slots: Arc<tokio::sync::Semaphore>,
}

impl Downloads {
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        let items: Vec<DownloadInfo> = std::fs::read_to_string(root.join("index.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        // Anything still marked as running was interrupted by a restart: the
        // partial file is on disk but nobody is writing it any more.
        let items: Vec<DownloadInfo> = items
            .into_iter()
            .map(|mut i| {
                // The app was closed while these were active - they are interrupted,
                // not paused, and get resumed automatically.
                if i.state == "running" || i.state == "queued" {
                    i.state = "stopped".into();
                }
                i
            })
            .collect();
        Downloads {
            root,
            items: Mutex::new(items),
            cancel: Mutex::new(HashMap::new()),
            slots: Arc::new(tokio::sync::Semaphore::new(MAX_ACTIVE)),
        }
    }

    /// Entries that should continue: interrupted runs and failures. Deliberately
    /// paused ones are not resumed - the user stopped those.
    pub fn pending(&self) -> Vec<DownloadInfo> {
        self.items
            .lock()
            .unwrap()
            .iter()
            .filter(|i| matches!(i.state.as_str(), "running" | "queued" | "stopped" | "error"))
            .cloned()
            .collect()
    }

    pub fn dir(&self) -> &Path {
        &self.root
    }

    fn save_locked(&self, items: &[DownloadInfo]) {
        let text = match serde_json::to_string_pretty(items) {
            Ok(t) => t,
            Err(_) => return,
        };
        let _ = std::fs::write(self.root.join("index.json"), text);
    }

    fn save(&self) {
        let items = self.items.lock().unwrap();
        self.save_locked(&items);
    }

    /// All items, running downloads first, then newest.
    pub fn list(&self) -> Vec<DownloadInfo> {
        let mut items = self.items.lock().unwrap().clone();
        items.sort_by(|a, b| {
            let running = (b.state == "running").cmp(&(a.state == "running"));
            running.then(b.created.cmp(&a.created))
        });
        items
    }

    pub fn get(&self, id: &str) -> Option<DownloadInfo> {
        self.items.lock().unwrap().iter().find(|i| i.id == id).cloned()
    }

    /// Fill in a cover that the provider did not deliver (found later via IMDb or
    /// from the stored detail data), so the card is not left blank.
    pub fn set_poster(&self, id: &str, poster: &str) {
        let mut items = self.items.lock().unwrap();
        if let Some(it) = items.iter_mut().find(|i| i.id == id) {
            if it.poster.as_deref() != Some(poster) {
                it.poster = Some(poster.to_string());
                self.save_locked(&items);
            }
        }
    }

    /// Where the detail page data of an item is cached (one file per title).
    fn meta_path(&self, kind: &str, id: &str) -> PathBuf {
        self.root.join(".meta").join(format!("{kind}-{id}.json"))
    }

    fn meta_image_path(&self, kind: &str, id: &str) -> PathBuf {
        self.root.join(".meta").join(format!("{kind}-{id}.img"))
    }

    /// The cover image stored next to the detail data - offline the remote URLs
    /// from the provider/IMDb are not reachable.
    pub fn read_meta_image(&self, kind: &str, id: &str) -> Option<Vec<u8>> {
        std::fs::read(self.meta_image_path(kind, id)).ok()
    }

    pub fn write_meta_image(&self, kind: &str, id: &str, bytes: &[u8]) {
        let path = self.meta_image_path(kind, id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, bytes);
    }

    /// Detail data for the offline detail view (plot, cast, episodes, ...).
    pub fn read_meta(&self, kind: &str, id: &str) -> Option<Value> {
        let text = std::fs::read_to_string(self.meta_path(kind, id)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn write_meta(&self, kind: &str, id: &str, payload: &Value) {
        let path = self.meta_path(kind, id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string(payload) {
            let _ = std::fs::write(path, text);
        }
    }

    /// Local file of a finished download - what the remux reads instead of a URL.
    pub fn local_file(&self, id: &str) -> Option<PathBuf> {
        let item = self.get(id)?;
        if item.state != "done" {
            return None;
        }
        let name = item.file?;
        let path = self.root.join(&item.id).join(name);
        path.exists().then_some(path)
    }

    /// User pressed stop: remember the intent so a restart does not resume it.
    pub fn stop(&self, id: &str) {
        if let Some(flag) = self.cancel.lock().unwrap().get(id) {
            flag.store(true, Ordering::Relaxed);
        }
        let mut items = self.items.lock().unwrap();
        if let Some(it) = items.iter_mut().find(|i| i.id == id) {
            if !matches!(it.state.as_str(), "done") {
                it.state = "paused".into();
            }
        }
        self.save_locked(&items);
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        self.stop(id);
        {
            let mut items = self.items.lock().unwrap();
            items.retain(|i| i.id != id);
            self.save_locked(&items);
        }
        let dir = self.root.join(id);
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        Ok(())
    }

    fn upsert(&self, entry: DownloadInfo) -> DownloadInfo {
        let mut items = self.items.lock().unwrap();
        if let Some(existing) = items.iter_mut().find(|i| i.id == entry.id) {
            *existing = entry.clone();
        } else {
            items.push(entry.clone());
        }
        entry
    }

    /// Start (or report) a download. Returns the entry the UI should show.
    pub fn start(
        self: &Arc<Self>,
        client: reqwest::Client,
        url: String,
        mut info: DownloadInfo,
    ) -> Result<DownloadInfo> {
        if let Some(existing) = self.get(&info.id) {
            if matches!(existing.state.as_str(), "running" | "queued" | "done") {
                return Ok(existing);
            }
        }
        let dir = self.root.join(&info.id);
        std::fs::create_dir_all(&dir)?;

        // Keep the progress of an interrupted run; the file is resumed, not restarted.
        let partial = dir.join(format!("source.{}.part", info.ext));
        let already = std::fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
        if already > 0 && info.done == 0 {
            info.done = already;
        }
        info.state = "queued".into();
        info.error = None;
        info.file = None;
        if info.created == 0 {
            info.created = crate::xtream::now_unix() as u64;
        }
        let entry = self.upsert(info);
        self.save();

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel.lock().unwrap().insert(entry.id.clone(), cancel.clone());

        let me = self.clone();
        let id = entry.id.clone();
        let ext = entry.ext.clone();
        let part = dir.join(format!("source.{ext}.part"));
        let finished = dir.join(format!("source.{ext}"));

        let slots = self.slots.clone();
        tokio::spawn(async move {
            // Wait for a free slot: everything stays queued and keeps its progress
            // until a transfer finishes.
            let slot = match slots.acquire().await {
                Ok(permit) => permit,
                Err(_) => return,
            };
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            {
                let mut items = me.items.lock().unwrap();
                if let Some(it) = items.iter_mut().find(|i| i.id == id) {
                    it.state = "running".into();
                }
                me.save_locked(&items);
            }

            // The provider throttles per connection (measured: 1.6 MB/s on one,
            // 10.3 MB/s on four), so large files are fetched in parallel ranges.
            // If that is unsupported or fails, one stream takes over.
            let probed = probe_source(&client, &url).await;
            let total_hint = probed.map(|(t, _)| t).unwrap_or(0);
            let mut result = Err(anyhow!("nicht gestartet"));
            match probed {
                Some((total, true)) if total >= PARALLEL_FROM => {
                    {
                        let mut items = me.items.lock().unwrap();
                        if let Some(it) = items.iter_mut().find(|i| i.id == id) {
                            it.total = total;
                        }
                    }
                    result = segmented(&client, &url, &part, total, &cancel, &me, &id).await;
                    if result.is_err() && !cancel.load(Ordering::Relaxed) {
                        // Some providers refuse several connections: start over with one.
                        // The parallel file is pre-allocated to full size, so it has to
                        // go - otherwise a resume would think it was complete.
                        let _ = std::fs::remove_file(&part);
                        result =
                            stream_to_file(&client, &url, &part, total_hint, &cancel, &me, &id)
                                .await;
                    }
                }
                // Everything else - including an unknown size or a failed probe -
                // goes straight to the single stream. Dropping the attempt here is
                // what produced "nicht gestartet".
                _ => {
                    result =
                        stream_to_file(&client, &url, &part, total_hint, &cancel, &me, &id).await;
                }
            }
            let cancelled = cancel.load(Ordering::Relaxed);
            let mut moved = false;
            if result.is_ok() {
                moved = std::fs::rename(&part, &finished).is_ok();
            }
            // On failure the partial file stays: starting the download again
            // continues at that byte instead of fetching everything anew.
            {
                let mut items = me.items.lock().unwrap();
                if let Some(it) = items.iter_mut().find(|i| i.id == id) {
                    match &result {
                        Ok(total) => {
                            it.total = (*total).max(it.total);
                            it.done = it.total;
                            it.state = "done".into();
                            it.file = Some(
                                finished
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_default(),
                            );
                            it.error = None;
                        }
                        Err(e) => {
                            // Cancelled by the user: stay paused, so a restart does not
                            // resume it behind their back.
                            it.state = if cancelled { "paused".into() } else { "error".into() };
                            if !cancelled {
                                it.error = Some(format!(
                                    "{e} - erneut starten setzt an dieser Stelle fort"
                                ));
                            }
                        }
                    }
                }
                me.save_locked(&items);
            }
            if !moved && result.is_ok() {
                eprintln!("[babyflix] download could not be finalized");
            }
            me.cancel.lock().unwrap().remove(&id);
            drop(slot);
        });

        Ok(entry)
    }
}

/// Size of the source and whether it honours byte ranges.
///
/// The range check is empirical - a ranged request answered with `206` - because
/// panels send non-standard `Accept-Ranges` values (this one says
/// `0-3225776938`), which made a perfectly range-capable source look incapable.
async fn probe_source(client: &reqwest::Client, url: &str) -> Option<(u64, bool)> {
    let resp = client
        .get(url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .header(reqwest::header::RANGE, "bytes=0-0")
        .send()
        .await
        .ok()?;
    let ranged = resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    let total = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next())
        .and_then(|n| n.trim().parse::<u64>().ok())
        .or_else(|| resp.content_length())
        .unwrap_or(0);
    (total > 0).then_some((total, ranged))
}

/// Fetch the file in `PARALLEL_PARTS` ranges into one pre-allocated file.
///
/// Each task seeks to its own offset and writes sequentially, so nothing has to be
/// concatenated afterwards and only one copy of the file exists on disk.
async fn segmented(
    client: &reqwest::Client,
    url: &str,
    part: &Path,
    total: u64,
    cancel: &Arc<AtomicBool>,
    me: &Arc<Downloads>,
    id: &str,
) -> Result<u64> {
    let parts = PARALLEL_PARTS.min((total / (4 * 1024 * 1024)).max(2));
    let chunk = total.div_ceil(parts);
    {
        let f = tokio::fs::File::create(part).await?;
        f.set_len(total).await?;
    }

    let mut handles = Vec::new();
    for i in 0..parts {
        let start = i * chunk;
        if start >= total {
            break;
        }
        let end = (start + chunk - 1).min(total - 1);
        let client = client.clone();
        let url = url.to_string();
        let path = part.to_path_buf();
        let cancel = cancel.clone();
        let me = me.clone();
        let id = id.to_string();
        handles.push(tokio::spawn(async move {
            range_to_file(&client, &url, &path, start, end, &cancel, &me, &id).await
        }));
    }

    let mut done: u64 = 0;
    for h in handles {
        match h.await {
            Ok(Ok(n)) => done += n,
            Ok(Err(e)) => return Err(e),
            Err(e) => return Err(anyhow!("{e}")),
        }
    }
    if done != total {
        bail!("unvollstaendig: {done} von {total} Bytes");
    }
    Ok(total)
}

async fn range_to_file(
    client: &reqwest::Client,
    url: &str,
    path: &Path,
    start: u64,
    end: u64,
    cancel: &Arc<AtomicBool>,
    me: &Arc<Downloads>,
    id: &str,
) -> Result<u64> {
    let mut written: u64 = 0;
    let mut backoff = 1u64;
    let mut no_progress = 0u32;
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("abgebrochen");
        }
        let from = start + written;
        if from > end {
            return Ok(written);
        }
        let before = written;
        let resp = client
            .get(url)
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .header(reqwest::header::RANGE, format!("bytes={from}-{end}"))
            .send()
            .await;
        let mut resp = match resp {
            Ok(r) if r.status() == reqwest::StatusCode::PARTIAL_CONTENT => r,
            Ok(r) if r.status().is_client_error()
                && r.status() != reqwest::StatusCode::REQUEST_TIMEOUT =>
            {
                bail!("Bereich {from}-{end} abgelehnt (HTTP {})", r.status())
            }
            Ok(_) => {
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(60);
                continue;
            }
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(60);
                continue;
            }
        };
        let mut file = tokio::fs::OpenOptions::new().write(true).open(path).await?;
        file.seek(std::io::SeekFrom::Start(from)).await?;
        let mut failed: Option<anyhow::Error> = None;
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    if cancel.load(Ordering::Relaxed) {
                        bail!("abgebrochen");
                    }
                    file.write_all(&chunk).await?;
                    written += chunk.len() as u64;
                    let mut items = me.items.lock().unwrap();
                    if let Some(it) = items.iter_mut().find(|i| i.id == id) {
                        it.done += chunk.len() as u64;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    failed = Some(anyhow!("{e}"));
                    break;
                }
            }
        }
        file.flush().await?;
        drop(file);
        if written > before {
            no_progress = 0;
            backoff = 1;
        } else {
            no_progress += 1;
        }
        if failed.is_none() && start + written > end {
            return Ok(written);
        }
        if no_progress > 30 {
            return Err(failed.unwrap_or_else(|| anyhow!("Bereich ohne Fortschritt")));
        }
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(60);
    }
}

/// Copy the response body to `part`, reporting progress into the shared list.
///
/// Panels drop connections mid-file (that is what `error decoding response body`
/// was: an aborted body, not data corruption). Each drop reopens the file at the
/// byte reached and continues. Long downloads can be interrupted dozens of times,
/// so the limit counts attempts *without* progress, not attempts in total.
async fn stream_to_file(
    client: &reqwest::Client,
    url: &str,
    part: &Path,
    total: u64,
    cancel: &Arc<AtomicBool>,
    me: &Arc<Downloads>,
    id: &str,
) -> Result<u64> {
    {
        let mut items = me.items.lock().unwrap();
        if let Some(it) = items.iter_mut().find(|i| i.id == id) {
            if it.total == 0 {
                it.total = total;
            }
        }
    }

    // A previous run may have left bytes behind - continue there.
    let mut done = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if total > 0 && done >= total {
        return Ok(done);
    }

    // Interruptions are normal: a sleeping Mac, a Wi-Fi change, a provider hiccup.
    // Retry with a growing pause and only give up when a run makes no progress at
    // all for a long time. A failed 4xx is final (expired link, wrong account).
    let mut backoff = 1u64;
    let mut no_progress = 0u32;
    let mut last_save = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(anyhow!("abgebrochen"));
        }
        let before = done;
        let mut request = client
            .get(url)
            // Never let the HTTP layer decode: a video file is not gzip, and a
            // mislabelled Content-Encoding aborts the body mid-transfer.
            .header(reqwest::header::ACCEPT_ENCODING, "identity");
        if done > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={done}-"));
        }
        let resp = match request.send().await {
            Ok(r) => r,
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(60);
                continue;
            }
        };
        let status = resp.status();
        if done > 0 && status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            return Ok(done);
        }
        if status.is_client_error()
            && status != reqwest::StatusCode::REQUEST_TIMEOUT
            && status != reqwest::StatusCode::TOO_MANY_REQUESTS
        {
            return Err(anyhow!("Anbieter antwortet mit HTTP {status}"));
        }
        if !status.is_success() {
            tokio::time::sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(60);
            continue;
        }
        if done > 0 && status != reqwest::StatusCode::PARTIAL_CONTENT {
            // The provider ignores ranges: start over instead of appending twice.
            let _ = std::fs::remove_file(part);
            done = 0;
            continue;
        }

        let mut file = if done > 0 {
            tokio::fs::OpenOptions::new().append(true).open(part).await?
        } else {
            tokio::fs::File::create(part).await?
        };
        let mut body = resp;
        let mut failed: Option<anyhow::Error> = None;
        loop {
            match body.chunk().await {
                Ok(Some(chunk)) => {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(anyhow!("abgebrochen"));
                    }
                    file.write_all(&chunk).await?;
                    done += chunk.len() as u64;
                    {
                        let mut items = me.items.lock().unwrap();
                        if let Some(it) = items.iter_mut().find(|i| i.id == id) {
                            it.done = done;
                            if it.total == 0 {
                                it.total = total;
                            }
                        }
                    }
                    if last_save.elapsed() >= Duration::from_secs(5) {
                        me.save();
                        last_save = Instant::now();
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    failed = Some(anyhow!("{e}"));
                    break;
                }
            }
        }
        file.flush().await?;
        drop(file);

        if done > before {
            no_progress = 0;
            backoff = 1;
        } else {
            no_progress += 1;
        }
        let finished = failed.is_none() && (total == 0 || done >= total);
        if finished {
            return Ok(done);
        }
        if no_progress > 30 {
            return Err(failed.unwrap_or_else(|| anyhow!("kein Fortschritt mehr")));
        }
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(60);
    }
}

/// Where downloads live.
///
/// A visible folder (`~/Movies/BabyFlix` on macOS, `~/Videos/BabyFlix` elsewhere)
/// instead of the app-data directory, which Finder hides by default and which made
/// the files impossible to find.
pub fn default_root(app_dir: &Path) -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok();
    if let Some(home) = home {
        #[cfg(target_os = "macos")]
        let sub = "Movies";
        #[cfg(not(target_os = "macos"))]
        let sub = "Videos";
        let dir = PathBuf::from(home).join(sub).join("BabyFlix");
        if std::fs::create_dir_all(&dir).is_ok() {
            return dir;
        }
    }
    app_dir.join("downloads")
}

/// Move a downloads folder from an older location.
///
/// Returns `true` when everything is at the new place (or there was nothing to
/// move). Folders are moved first and `index.json` last, so a failure never leaves
/// an index pointing at files that stayed behind - the caller then keeps using the
/// old folder instead.
pub fn migrate(old: &Path, new: &Path) -> bool {
    if old == new || !old.exists() {
        return true;
    }
    if std::fs::create_dir_all(new).is_err() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(old) else { return true };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries.flatten() {
        if entry.path().is_dir() {
            dirs.push(entry.path());
        } else {
            files.push(entry.path());
        }
    }
    for path in dirs {
        let Some(name) = path.file_name() else { continue };
        let target = new.join(name);
        if target.exists() {
            continue;
        }
        if std::fs::rename(&path, &target).is_err() {
            // Different volume or no permission: leave everything where it is.
            return false;
        }
    }
    for path in files {
        let Some(name) = path.file_name() else { continue };
        let target = new.join(name);
        if target.exists() {
            continue;
        }
        if std::fs::rename(&path, &target).is_err() {
            return false;
        }
    }
    let _ = std::fs::remove_dir(old);
    true
}

/// Open a folder in the platform's file manager.
pub fn open_folder(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(target_os = "windows")]
    let cmd = "explorer";
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = "xdg-open";
    let mut child = std::process::Command::new(cmd);
    child.arg(path);
    // The AppImage's bundled libraries must not leak into the system file manager.
    crate::remux::hidden(&mut child);
    child
        .spawn()
        .map(|_| ())
        .map_err(|e| anyhow!("{e}"))
}

#[cfg(test)]
mod tests {
    use super::{DownloadInfo, Downloads};

    fn info(id: &str) -> DownloadInfo {
        DownloadInfo {
            id: id.into(),
            kind: "movie".into(),
            source_id: "1".into(),
            title: "Test".into(),
            subtitle: None,
            poster: None,
            series_id: None,
            season: None,
            episode: None,
            ext: "mkv".into(),
            total: 0,
            done: 0,
            state: "done".into(),
            error: None,
            file: Some(format!("source.mkv")),
            created: 1,
        }
    }

    /// A running download that was interrupted by a restart must not look active.
    #[test]
    fn interrupted_downloads_become_stopped() {
        let dir = std::env::temp_dir().join(format!("babyflix-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut running = info("movie-1");
        running.state = "running".into();
        std::fs::write(
            dir.join("index.json"),
            serde_json::to_string(&vec![running]).unwrap(),
        )
        .unwrap();

        let dl = Downloads::new(dir.clone());
        let list = dl.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].state, "stopped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// End to end: HTTP response -> file on disk -> done. Uses a throwaway server
    /// so the whole path (reqwest stream, progress, rename) is covered.
    #[test]
    fn a_download_is_written_to_disk_and_marked_done() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = b"hello babyflix downloads".to_vec();
        let served = body.clone();
        std::thread::spawn(move || {
            for _ in 0..6 {
                if let Ok((mut sock, _)) = listener.accept() {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf);
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        served.len()
                    );
                    let _ = sock.write_all(head.as_bytes());
                    let _ = sock.write_all(&served);
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("babyflix-dl-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dl = Arc::new(Downloads::new(dir.clone()));
        let mut entry = info("movie-9");
        entry.state = "running".into();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            dl.start(
                reqwest::Client::new(),
                format!("http://{addr}/file.mkv"),
                entry,
            )
            .expect("start");
            for _ in 0..200 {
                if dl.get("movie-9").map(|i| i.state) == Some("done".to_string()) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        });

        let done = dl.get("movie-9").expect("entry");
        assert_eq!(done.state, "done", "download must finish: {:?}", done.error);
        assert_eq!(done.done as usize, body.len());
        assert_eq!(done.total as usize, body.len());
        let file = dl.local_file("movie-9").expect("local file");
        assert_eq!(std::fs::read(&file).unwrap(), body);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The parallel path must assemble the ranges byte-exactly. Uses a local
    /// server that honours Range requests and a file big enough to be split.
    #[test]
    fn parallel_ranges_are_assembled_correctly() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;

        // 20 MB, deterministic content.
        let data: Arc<Vec<u8>> = Arc::new((0..20_000_000u32).map(|i| (i % 251) as u8).collect());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let served = data.clone();
        std::thread::spawn(move || {
            for _ in 0..32 {
                let Ok((mut sock, _)) = listener.accept() else { continue };
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let mut start = 0u64;
                let mut end = served.len() as u64 - 1;
                for line in req.lines() {
                    if line.to_ascii_lowercase().starts_with("range:") {
                        let v = line.split('=').nth(1).unwrap_or("").trim().to_string();
                        let mut it = v.split('-');
                        start = it.next().unwrap_or("0").parse().unwrap_or(0);
                        if let Some(e) = it.next() {
                            if !e.is_empty() {
                                end = e.parse().unwrap_or(end);
                            }
                        }
                    }
                }
                let end = end.min(served.len() as u64 - 1);
                let slice = &served[start as usize..=end as usize];
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                    slice.len(), start, end, served.len()
                );
                let _ = sock.write_all(head.as_bytes());
                let _ = sock.write_all(slice);
            }
        });

        let dir = std::env::temp_dir().join(format!("babyflix-dl-par-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dl = Arc::new(Downloads::new(dir.clone()));
        let mut entry = info("movie-77");
        entry.state = "running".into();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            dl.start(reqwest::Client::new(), format!("http://{addr}/f.mkv"), entry)
                .expect("start");
            for _ in 0..600 {
                if dl.get("movie-77").map(|i| i.state) == Some("done".to_string()) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        });

        let done = dl.get("movie-77").expect("entry");
        assert_eq!(done.state, "done", "download failed: {:?}", done.error);
        assert_eq!(done.total, data.len() as u64);
        let file = dl.local_file("movie-77").expect("local file");
        let got = std::fs::read(&file).expect("read");
        assert_eq!(got.len(), data.len(), "size");
        assert!(got == *data, "content must match byte for byte");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A body that ends early (the provider drops the connection - this is what
    /// "error decoding response body" was) must be resumed, not restarted.
    #[test]
    fn a_dropped_connection_is_resumed() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;

        let data: Arc<Vec<u8>> = Arc::new((0..6_000_000u32).map(|i| (i / 7 % 251) as u8).collect());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let served = data.clone();

        std::thread::spawn(move || {
            for _ in 0..8 {
                let Ok((mut sock, _)) = listener.accept() else { continue };
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let mut range: Option<(u64, u64)> = None;
                for line in req.lines() {
                    if line.to_ascii_lowercase().starts_with("range:") {
                        let v = line.split('=').nth(1).unwrap_or("").trim().to_string();
                        let mut it = v.split('-');
                        let a = it.next().unwrap_or("0").parse().unwrap_or(0);
                        let b = it
                            .next()
                            .filter(|x| !x.is_empty())
                            .and_then(|x| x.parse().ok())
                            .unwrap_or(served.len() as u64 - 1);
                        range = Some((a, b.min(served.len() as u64 - 1)));
                    }
                }
                match range {
                    Some((a, b)) => {
                        let slice = &served[a as usize..=b as usize];
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                            slice.len(), a, b, served.len()
                        );
                        let _ = sock.write_all(head.as_bytes());
                        let _ = sock.write_all(slice);
                    }
                    None => {
                        // First full request: promise everything, deliver 2 MB, cut.
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                            served.len()
                        );
                        let _ = sock.write_all(head.as_bytes());
                        let _ = sock.write_all(&served[..2_000_000]);
                        // drop the socket without finishing the body
                    }
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("babyflix-dl-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dl = Arc::new(Downloads::new(dir.clone()));
        let mut entry = info("movie-88");
        entry.state = "running".into();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            dl.start(reqwest::Client::new(), format!("http://{addr}/f.mkv"), entry)
                .expect("start");
            for _ in 0..400 {
                if dl.get("movie-88").map(|i| i.state) == Some("done".to_string()) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        });

        let done = dl.get("movie-88").expect("entry");
        assert_eq!(done.state, "done", "download failed: {:?}", done.error);
        let file = dl.local_file("movie-88").expect("local file");
        let got = std::fs::read(&file).expect("read");
        assert_eq!(got.len(), data.len(), "size after resume");
        assert!(got == *data, "content must survive the dropped connection");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without a Content-Length the probe cannot tell the size. That used to abort
    /// the whole download ("nicht gestartet"); it has to stream from zero instead.
    #[test]
    fn a_source_without_length_still_downloads() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;

        let body = b"no content length here".to_vec();
        let served = body.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for _ in 0..6 {
                let Ok((mut sock, _)) = listener.accept() else { continue };
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf);
                // chunked: no Content-Length at all
                let head = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                let _ = sock.write_all(head.as_bytes());
                let _ = sock.write_all(format!("{:x}\r\n", served.len()).as_bytes());
                let _ = sock.write_all(&served);
                let _ = sock.write_all(b"\r\n0\r\n\r\n");
            }
        });

        let dir = std::env::temp_dir().join(format!("babyflix-dl-nolen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dl = Arc::new(Downloads::new(dir.clone()));
        let mut entry = info("movie-99");
        entry.state = "running".into();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            dl.start(reqwest::Client::new(), format!("http://{addr}/f.mkv"), entry)
                .expect("start");
            for _ in 0..200 {
                if dl.get("movie-99").map(|i| i.state) == Some("done".to_string()) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        });

        let done = dl.get("movie-99").expect("entry");
        assert_eq!(done.state, "done", "download failed: {:?}", done.error);
        let file = dl.local_file("movie-99").expect("local file");
        assert_eq!(std::fs::read(&file).unwrap(), body);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only interrupted runs are resumed automatically - a deliberate stop is not.
    #[test]
    fn only_interrupted_downloads_are_pending() {
        let dir = std::env::temp_dir().join(format!("babyflix-dl-pending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dl = Downloads::new(dir.clone());

        let mut running = info("movie-a");
        running.state = "running".into();
        let mut stopped = info("movie-b");
        stopped.state = "stopped".into();
        let mut queued = info("movie-c");
        queued.state = "queued".into();
        let mut paused = info("movie-d");
        paused.state = "paused".into();
        let done = info("movie-e");
        for e in [running, stopped, queued, paused, done] {
            dl.upsert(e);
        }

        let mut ids: Vec<String> = dl.pending().into_iter().map(|i| i.id).collect();
        ids.sort();
        assert_eq!(ids, vec!["movie-a", "movie-b", "movie-c"]);

        // Pressing stop marks the entry as paused, so a restart leaves it alone.
        dl.stop("movie-a");
        assert_eq!(dl.get("movie-a").unwrap().state, "paused");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A running entry from before the restart is interrupted (and resumable);
    /// a paused one keeps its state and is left alone.
    #[test]
    fn restart_marks_interrupted_and_keeps_paused() {
        let dir = std::env::temp_dir().join(format!("babyflix-dl-restart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let dl = Downloads::new(dir.clone());
            let mut running = info("movie-r");
            running.state = "running".into();
            let mut paused = info("movie-p");
            paused.state = "paused".into();
            dl.upsert(running);
            dl.upsert(paused);
            dl.save();
        }
        let dl = Downloads::new(dir.clone());
        assert_eq!(dl.get("movie-r").unwrap().state, "stopped");
        assert_eq!(dl.get("movie-p").unwrap().state, "paused");
        let ids: Vec<String> = dl.pending().into_iter().map(|i| i.id).collect();
        assert_eq!(ids, vec!["movie-r"], "only the interrupted one resumes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A local file is only usable when the download finished.
    #[test]
    fn local_file_requires_a_finished_download() {
        let dir = std::env::temp_dir().join(format!("babyflix-dl-test2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dl = Downloads::new(dir.clone());
        let mut entry = info("movie-2");
        entry.state = "stopped".into();
        dl.upsert(entry.clone());
        assert!(dl.local_file("movie-2").is_none());

        entry.state = "done".into();
        dl.upsert(entry);
        std::fs::create_dir_all(dir.join("movie-2")).unwrap();
        std::fs::write(dir.join("movie-2/source.mkv"), b"x").unwrap();
        assert!(dl.local_file("movie-2").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
