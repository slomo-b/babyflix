# Changelog

## [1.5.45] — 2026-12-29

### Fixed (Linux)
- **The Linux AppImage starts normally again.** 1.5.44 bundled the complete GStreamer
  "bad"/"ugly" plugin sets. Plugins such as Intel Media SDK (`msdk`), CUDA, frei0r, vulkan and
  LADSPA crash or stall WebKitGTK's sandboxed GStreamer plugin scanner on machines without that
  hardware (measured on Omarchy/Arch), so the app stayed on *"BabyFlix wird geladen…"*. The
  AppImage now bundles only the proven GStreamer **base + good** plugins plus
  `libgstlibav.so` (H.264/HEVC/AAC/AC-3/DTS decoders) and `libgstvideoparsersbad.so` (H.26x
  parsers). On Omarchy the webview now reports H.264, HEVC, AAC, AC-3/E-AC-3 as supported and
  plays the remuxed stream.
- **Release publishing without partial `latest.json`:** the workflow uploads all artifacts to a
  **draft release** and a final `publish` job verifies that `latest.json` lists every platform
  before it makes the release latest (with `RELEASE_NOTES.md`). The updater no longer fails with
  *"None of the fallback platforms … were found"* while other platforms are still building, and
  the release includes the Linux verification that the codec plugins are present (and the
  scanner-breaking plugins are absent).

## [1.5.44] — 2026-12-29

### Fixed (Linux)
- **Linux playback works out of the box.** On Linux the webview is WebKitGTK, which decodes
  H.264/HEVC/AAC through GStreamer. The release AppImage only bundled the GStreamer base/good
  plugins — no H.264 or AAC decoder — so WebKitGTK reported *every* codec as unsupported and no
  movie, series or live channel could play. The Linux build now installs `gstreamer1.0-libav`,
  `gstreamer1.0-plugins-bad` and `gstreamer1.0-plugins-ugly` before bundling, so the AppImage ships
  the decoders and parsers (`avdec_h264`, `avdec_aac`, `h264parse`, `qtdemux`, `pulsesink`, …).
  The release workflow verifies the plugins are present in the finished AppImage.
- **System FFmpeg works inside the AppImage.** Child processes (`ffmpeg`, `ffprobe`, `xdg-open`)
  no longer inherit the AppImage's bundled `LD_LIBRARY_PATH`/`PATH` entries. On Arch/Omarchy the
  system `/usr/bin/ffmpeg` previously died with `symbol lookup error` (bundled Ubuntu `libcurl`/
  `nghttp2`), so preparing any stream failed. The AppImage now cleans those paths for its child
  processes.
- **Deb/RPM and dev builds:** `gstreamer1.0-libav`, `gstreamer1.0-plugins-bad` and
  `gstreamer1.0-plugins-ugly` are listed as *Recommends*, and the player/Settings show a clear
  hint with the exact install command if the system is missing the codecs.

## [1.5.43] — 2026-12-26

### Added
- **Picture format can be chosen manually.** In the player's track panel there is a new
  **Picture format** group: *Original*, *16:9*, *4:3*, *2.39:1*, *Stretch* and *Zoom*. The choice is
  remembered across sessions.

  This fixes films that look stretched: anamorphic sources (e.g. the 4K episodes of *Ragnarök* are
  stored as 3840×1920 with a pixel ratio of 8:9, i.e. actually 16:9) lose their pixel ratio when the
  preparation copies them into a transport stream — hls.js only knows the ratio if it is inside the
  video stream itself. Forcing a format scales the picture horizontally to the target ratio and keeps
  the whole frame.

## [1.5.42] — 2026-12-23

### Added
- **Download whole seasons from anywhere.** Every series card — on the series page, in search results
  and in the home rows — now has a download button in its top-right corner. It opens a picker:

  - all seasons with their episode count; seasons that already have episodes show how many are
    saved, complete seasons are marked as such,
  - choose one or several seasons (or "All seasons") and start — only missing episodes are queued,
  - the series detail page now offers **"Download season"** (current season) and **"All seasons…"**
    (the same picker, with the current season preselected).

## [1.5.41] — 2026-12-22

### Fixed
- **Downloaded films often played without sound until you seeked or reloaded.** The player called
  `video.play()` at `loadedmetadata`, before hls.js had appended the audio track. WebKit then starts
  video-only and stays silent until a seek or reload rebuilds the audio pipeline.

  Playback now starts once **both** the video and the audio buffer have been appended (with a 1.5 s
  timeout so video-only streams still start). Applies to downloads and streaming alike.

## [1.5.40] — 2026-11-28

### Fixed
- **No downloaded film played (regression from 1.5.37).** While reworking the fallback encoder the
  whole audio block fell out of the FFmpeg command — the preparation ran without `-c:a`, so the audio
  was encoded with the muxer's defaults and hls.js rejected the first segment
  (`bufferAppendingError`), resetting the media source in an endless loop.

  Measured with an affected film in a real WKWebView:

  | preparation | result |
  |---|---|
  | without audio flags (1.5.37–1.5.39) | `bufferAppendingError`, `mediaSourceRequiresReset`, nothing plays |
  | with `-c:a aac -ac 6 -b:a 640k` | appends, seeks, `videoWidth = 1920×1036`, no error |

  Nothing has to be downloaded again.

- **HEVC output is tagged `hvc1`**, which is the sample entry WebKit's MSE expects.

### Changed
- **Leftover preparation folders are cleaned at startup.** They were only deleted when a session
  ended normally, so restarts left them behind — 51 GB in the current installation.

## [1.5.39] — 2026-11-28

### Fixed
- **"(T)Raumschiff Surprise" could not be played.** The catalogue lists the film as `mp4`, but the
  provider only serves it as `mkv`: asking for the `mp4` URL returned **HTTP 551 with no data**, so
  the player waited forever on an empty stream.

  The app now probes the other usual containers (`mkv`, `mp4`, `avi`, `m4v`) when the first attempt
  delivers nothing, remembers the one that works (six hours) and uses it for playback, streaming
  probes and downloads alike.

  Measured for this film:

  | request | response |
  |---|---|
  | `ext=mp4` | `551`, `text/html`, 0 bytes |
  | `ext=mkv` | `200`, `video/x-matroska`, 376 MB (HEVC 1920×818 + AC-3 5.1) |

## [1.5.38] — 2026-11-23

### Fixed
- **Downloaded series stopped at the end of an episode.** The player only treats `series` as part of
  a series chain, and downloaded episodes are played as `local` — so there was no next episode, no
  auto-play and no end card ("watch again"). Local episodes now belong to their series too:
  - the next episode is taken from the **downloads** (so it plays offline) — the next one that is
    actually available, in season/episode order,
  - the end card and the automatic countdown work as they do when streaming,
  - "random episode" picks from the downloaded episodes of that series,
  - the history entry stays shared with the streamed version.

## [1.5.37] — 2026-11-20

### Added
- **Download activity in the sidebar.** The bottom-left corner shows the three active transfers with
  their progress, how many more are queued, and whether anything is paused or failed. Series entries
  are labelled with their episode (`S1 · E2 – …`) so they are distinguishable. Clicking opens the
  Downloads page.

### Fixed
- **Re-encoded 4K films stuttered.** When a machine cannot play a copied 10-bit stream, the fallback
  re-encoded at the source resolution — measured at **1.01× realtime**, so the buffer ran dry every
  few seconds. The fallback now caps at **1080p with `libx264 -preset ultrafast`**, which runs at
  **2.3× realtime** on the same machine.

## [1.5.36] — 2026-11-16

### Changed
- **Sound keeps its quality.** Preparing a film converted audio to 192 kbit **stereo** — audibly
  poor on a 4K film. The audio now keeps its layout and gets a bitrate that does not throw anything
  away:

  - AAC up to 5.1 is **copied untouched** (measured: 6 channels append fine in a real WKWebView),
  - AC-3/E-AC-3/DTS become **AAC 5.1 at 640 kbit** (stereo sources: 320 kbit),
  - 7.1 (8 channels) is folded to 5.1 — 8 channels break the player's audio buffer.

  Checked all 44 downloads: **16 were affected** by the old low-quality path, **28** already played
  their original audio.

## [1.5.35] — 2026-11-15

### Fixed
- **4K films stuttered every few seconds.** 1.5.34 re-encoded 10-bit video to H.264 — measured on the
  affected film that took **118.8 s for 120 s of film (1.01× realtime)**, so the player ran into a
  buffer underrun every few seconds. Copying the video instead needs **1.6 s for the same 120 s
  (76× realtime)**, because the platform decodes HEVC Main 10 natively.

  | | 120 s of film | speed |
  |---|---|---|
  | re-encode (1.5.34) | 118.8 s | 1.01× |
  | copy (1.5.35) | 1.6 s | 76× |

  The video is copied again. If a machine really cannot render a copied stream — nothing plays after
  14 s, or a media error occurs — the player retries **once** with a re-encode instead of hanging.

## [1.5.34] — 2026-11-14

### Fixed
- **Films that never started playing (spinner at 00:00).** The actual cause is **multichannel
  audio**: 15 of the 29 downloads carry 6 or 8 channels, and copying 7.1 AAC into the stream makes
  WebKit's audio buffer fail (`bufferAppendingError`, "audio SourceBuffer error") — the player then
  shows a spinner forever. Multichannel tracks are now downmixed to AAC stereo, which plays
  reliably. Verified in a real WKWebView: 8-channel AAC produced the error immediately, stereo
  buffered 32 s without a single error.

  This also corrects the diagnosis of 1.5.33: the black pictures were not caused by 10-bit video.
  The 10-bit conversion stays (it costs nothing for files that need it) but its bitrate now follows
  the resolution (4K 25 Mbit, 1080p 10 Mbit instead of a flat 12 Mbit), so quality holds up.

## [1.5.33] — 2026-11-14

### Fixed
- **Downloaded films played without sound.** Their audio is AC-3, and the remux copied it into the
  MPEG-TS playlist. The platform reports MSE support for AC-3 but plays no sound. AC-3, E-AC-3, DTS
  and TrueHD are now always converted to AAC — for downloads and live channels alike.

- **Some films showed a black picture.** Those are 10-bit files (HEVC Main 10, 4K).
  `isTypeSupported` reports them as playable, but WebKit's MSE does not render them. 10-bit video is
  now re-encoded to 8-bit H.264 using the hardware encoder (`h264_videotoolbox`), so even 4K sources
  stay faster than realtime.

### Notes
- All **29 downloaded files were checked**: none is truncated or corrupt (every file matches its
  expected size). 11 carry AC-3 audio and 4 are 10-bit — exactly the two groups that misbehaved.
- Nothing has to be downloaded again; playback prepares the existing file with the new rules.

## [1.5.32] — 2026-11-11

### Changed
- **Detail pages prefer IMDb data.** Title, plot, cast, rating, genres, year and the poster come from
  IMDb wherever it has them; the provider values are only the fallback (its `rating` is often just
  the release year). The language tag is stripped from the displayed title
  (`DE - Ziemlich beste Freunde (2011)` → `Ziemlich beste Freunde (2011)`), and the IMDb lookup now
  searches without that prefix and the year — which fixes titles that previously found no match.
- **Downloads store their detail page completely, including the artwork.** The cover is downloaded
  and saved next to the metadata (`downloads/.meta/<kind>-<id>.img`) and served by the app under
  `/api/local_image`, so the detail page and the cards keep their poster without internet. Existing
  downloads are completed on the next online start.

### Added
- **A real offline series view.** The detail page of a downloaded series lists its seasons and every
  episode with its state — *available offline*, *downloading %*, *not downloaded* — plus a season
  picker, an "Only offline" filter, "Download season" to queue all missing episodes at once, and
  play/delete per episode.

## [1.5.31] — 2026-11-11

### Fixed
- **Some downloads showed a placeholder title like "Film #1608660".** For a few films the provider
  answers `get_vod_info` with an empty info block, so the item was named `Film #<id>`. Missing name,
  cover, extension and rating are now filled from the catalogue entry, which always has them. This
  also fixes the streaming detail page, and stored copies are repaired on the next request.
- **Some downloads had no cover at all** (the provider delivers no artwork for those titles). The
  cover is now taken from the stored detail data — which includes the IMDb image — and written into
  the download entry, so the card keeps its poster. Existing entries are repaired on the next online
  start.

## [1.5.30] — 2026-11-11

### Added
- **Downloads open their own detail page.** Clicking a downloaded film or series shows the same
  layout as when streaming: backdrop, poster, year, rating, plot, cast and — for series — the full
  episode list with the episodes you already have. The data is a copy stored with the download, so
  the page works **without internet**. Missing episodes can be downloaded right there.
- **Stored metadata for older downloads** is filled in automatically in the background on the next
  online start, so existing entries get the same view.

### Changed
- **Download cards use real poster artwork** (2:3) instead of landscape thumbnails that cropped
  portrait covers, with a clean initials tile when no image exists. Episode downloads now save the
  series poster rather than a still.
- The play button on a card still starts playback immediately; clicking anywhere else opens the
  detail page.

## [1.5.29] — 2026-11-11

### Fixed
- **Safer move of the existing downloads.** 1.5.28 moves the downloads out of the app-data folder
  into the visible one. That move now transfers folders first and `index.json` last, and aborts
  without touching the index if anything fails (different volume, missing permission) — the app then
  keeps using the old folder. An index can never point at files that stayed behind.

### Changed
- **Downloads run as an orderly background queue.** At most three transfers at a time; the rest wait
  as *Queued* and start by themselves. Browsing or watching does not affect them.
- **An interruption no longer ends a download.** A dropped connection, a Wi-Fi change or the Mac
  going to sleep is retried with a growing pause (1 s up to 60 s) and continues at the exact byte.
  Only a 4xx answer (expired link, wrong account) stops it, and a run gives up only after a long
  stretch without any progress.
- **Interrupted downloads resume on their own after a restart.** Entries that were active when the app
  closed are marked *Interrupted* and continue after login — with the cached session, so this also
  works without a network. Only a download you stopped yourself remains paused.

## [1.5.28] — 2026-11-11

### Fixed
- **The downloads could not be found on the Mac.** They lived in
  `~/Library/Application Support/…`, a folder Finder hides by default. They now go to a normal,
  visible folder:

  | platform | folder |
  |---|---|
  | macOS | `~/Movies/BabyFlix` |
  | Windows / Linux | `~/Videos/BabyFlix` |

  Existing downloads are moved there automatically on the next start — entry by entry on the same
  volume, so the current 41 GB do not have to be fetched again. The Downloads page shows the folder
  path under the header and "Show in Finder" opens it.

- **The app could not be used offline.** Every start performed a provider login; without internet the
  session stayed empty and the UI was stuck on the login screen — although catalogues and downloads
  were on disk. The last successful session is cached (`session.json`) and restored **before** the UI
  sends its first request; the provider login then runs in the background and replaces it when it
  succeeds. Offline the app opens with the cached catalogues, and downloaded films and episodes play.

## [1.5.27] — 2026-11-10

### Added
- **Series downloads are grouped by series.** The Downloads page now shows one card per series
  ("6 Folgen · 3.2 GB") instead of one card per episode. Clicking it opens a full-width episode list
  below the grid:

  - every episode of the seasons that have downloads, with the downloaded ones showing size, play and
    delete,
  - episodes that are **not** downloaded are dimmed and marked *Not downloaded* — so it is visible at
    a glance which episodes of a series are still missing.

- Season and episode numbers are stored with each download now (previously only inside the subtitle
  text), which is what makes grouping and ordering reliable.

## [1.5.26] — 2026-11-10

### Changed
- **The Downloads page is a proper library now.** Instead of one long list it groups by state —
  *Downloading now*, *Available offline*, *Stopped & failed* — each with a count and the total size.
  Items are poster cards in a responsive grid, with a state badge (percentage while running), a
  progress bar along the bottom edge of the poster, and play / resume / delete where they apply.
- **Filters and sorting:** All / Movies / Series / Active (each with a count), plus Newest first,
  Title A–Z and Largest first.

## [1.5.25] — 2026-11-10

### Fixed
- **Downloads showed "nicht gestartet".** When the size probe failed — no `Content-Length`, or a
  ranged probe answered with `200` — the start routine dropped the attempt instead of falling back to
  a plain stream. It always streams now and learns the size from the body.

- **Downloads still aborted with "error decoding response body".** The range check read
  `Accept-Ranges` and expected the word `bytes`, but this provider sends `0-3225776938`. A perfectly
  range-capable source therefore looked incapable: every dropped connection restarted at byte 0, and
  the retries ran out (the Lord of the Rings download died at 368 MB of 5.3 GB).

  Range support is detected empirically now (`206 Partial Content`), verified against the provider:

  | request | response |
  |---|---|
  | `Range: bytes=0-1048575` | `206`, `Content-Range: bytes 0-1048575/5709419639` |

- **Retries count attempts without progress, not attempts in total.** A 5 GB file can be interrupted
  dozens of times; each interruption resumes at the byte reached, so only five fruitless attempts in
  a row give up.

## [1.5.24] — 2026-11-10

### Fixed
- **Searching was slow because every request asked the provider for its category list.** The adult
  filter needs the category names, and that lookup ran on *every* browse/search request — three times
  per search and serialised by the panel's single connection. Measured on the running app:

  | request | duration |
  |---|---|
  | browse without the adult filter (`hide_adult=false`) | 0.09–0.13 s |
  | browse with it (`hide_adult=true`) | 0.61–1.03 s (panel round-trip alone: 0.52 s) |

  The ids are cached for ten minutes now (a failed lookup is not cached), so a search no longer waits
  for the provider.

- **IMDb data of a search only lived in memory.** After every restart the first search resolved up to
  60 titles again, one network lookup each. The cache is now stored on disk (`cache/imdb.json`) and
  reused.

- **A thin coloured hairline on the left edge of the primary button** (visible in WebKit): the
  gradient was painted through the 1 px transparent border. The border is gone and the background is
  clipped to the padding box.

### Added
- **The search page remembers the last query** and opens with it instead of an empty field.

## [1.5.23] — 2026-11-10

### Fixed
- **Downloads stopped with "error decoding response body".** Two causes, both handled:

  - The HTTP client was allowed to decode `Content-Encoding`, and a mislabelled or truncated body
    aborts that decoder mid-file. Download requests now send `Accept-Encoding: identity`.
  - The provider **drops the connection mid-file** — the same behaviour that made FFmpeg stop early
    in 1.5.20. A download now reopens at the byte it reached and continues: in the single-stream path
    and in each of the four parallel ranges.

- **An interrupted download resumes instead of starting over.** The partial file is kept, the
  Downloads page offers **Resume** for stopped/failed entries, and pressing download again on a film
  or episode continues at that byte.

  Verified by a test whose server promises the full file, delivers 2 MB and cuts the connection: the
  result is still byte-identical to the source.

## [1.5.22] — 2026-11-10

### Changed
- **Downloads are about six times faster.** The provider throttles per connection — measured on a
  real film: **1.6 MB/s** with one connection, **6.3 MB/s** with two, **10.3 MB/s** with four. Files
  from 16 MB upwards are fetched in four parallel byte ranges straight into one pre-allocated file
  (no concatenation, no second copy on disk). If a provider refuses ranges or extra connections, the
  download falls back to a single stream automatically.

  Verified by a test that downloads a 20 MB file through a range-capable server and compares the
  result byte for byte.

### Notes on "compress without losing quality"
- Video is already compressed; re-encoding it *losslessly* makes files bigger, not smaller. Changing
  the container (MKV → MP4) saves roughly 0.1 %.
- The only lossless savings would be dropping tracks. A sampled film (Episode II) carries five:
  HEVC video, DTS audio, two subtitle tracks and an embedded cover image. The subtitles are what the
  subtitle feature uses, and the audio is the film itself — so there is nothing to drop without
  losing function, and the gain would be a few percent at most.
- Real savings always mean a **lossy re-encode** (e.g. HEVC CRF 20): typically 40–60 % smaller with
  no visible difference, but slower than realtime. Not built yet.

## [1.5.21] — 2026-11-10

### Added
- **Downloads for offline playback.** Films and single episodes can be saved with one click and then
  play without a connection.

  - The file is stored **as the provider delivers it** — no re-encoding, so the download runs at line
    speed and nothing changes in quality (typically 2–10 GB per film).
  - Location: the app's own folder, `…/com.babyflix.player/downloads/<kind>-<id>/source.<ext>`. A
    button opens it in Finder (Explorer on Windows).
  - New **Downloads** page in the sidebar: progress, size, play, stop, delete, total used space.
    Downloads keep running while you use the app; an interrupted one appears as "stopped" after a
    restart and can be started again.
  - A download button sits on the film page and on every episode row.
  - Playback uses the normal preparation path with the **local file** as input, so codecs, the
    audio-track choice and subtitles behave exactly as when streaming — and no network is involved.
  - The history entry is shared with the streamed version, so "continue watching" keeps working.

## [1.5.20] — 2026-11-04

### Fixed
- **Films stalled for 2–3 seconds mid-way and came back with delayed sound.** The panel closes its
  HTTP connections in the middle of a file. FFmpeg treats that as a normal end of input, so the
  preparation stopped early, the playlist ended and the player had to prepare everything again from
  the current position — the black screen with the spinner.

  Measured against a server that cuts the connection after 1 MB (FFmpeg 6.1.1, the bundled build):

  | | result |
  |---|---|
  | without reconnect | reads **1.4 s** of the file, exit `0` (looks like a normal end) |
  | with reconnect | reopens with `Range: 0, 1048576, 2097152, …` and keeps reading |

  The input is now opened with `-reconnect 1 -reconnect_streamed 1
  -reconnect_on_network_error 1 -reconnect_delay_max 5`, plus `-rw_timeout 15` so a connection that
  dies silently is given up on instead of blocking forever.
- **The reason for a stopped preparation is no longer invisible.** FFmpeg's messages went to
  `/dev/null`; they are written to `babyflix-ffmpeg.log` in the temp directory now.

## [1.5.19] — 2026-11-02

### Fixed
- **A pause of a few minutes could make a film unresumable.** The preparation (FFmpeg session and
  its segments) was discarded after **120 seconds** without a request — and a paused player requests
  nothing. Resuming then hit a dead session, the player retried in place and nothing happened; only
  closing the film and starting it again helped. Idle sessions now live 30 minutes (live channels
  60), and the player pings its playlist once a minute while paused, so even a long pause keeps the
  preparation alive.
- **A lost session now recovers by itself.** A fatal network error on a prepared stream starts a
  fresh preparation at the current position instead of retrying the dead session four times and then
  showing the error overlay.

## [1.5.18] — 2026-10-31

### Fixed
- **1.5.17 could not play anything.** The new hls.js option `liveMaxLatencyDurationCount` is only
  accepted together with `liveSyncDurationCount`; without it hls.js throws
  `Illegal hls.js config: "liveMaxLatencyDurationCount" must be greater than "liveSyncDurationCount"`
  and the player showed "Stream konnte nicht geladen werden". Both are set now (3 segments, no
  catching up to a live edge), which keeps the jump fix from 1.5.17.
- **A rejected hls.js option can no longer stop playback.** The player instance is created inside a
  guard: if hls.js rejects a tuning option, playback continues with defaults instead of the error
  overlay.

## [1.5.17] — 2026-10-31

### Fixed
- **Films jumped forward by 30–40 minutes while watching.** The preparation writes the playlist
  **11–24× faster than realtime** (measured: 16.7 minutes of film after 90 seconds), so hls.js saw a
  growing "live" stream. For live streams hls.js starts at the live edge (`liveSyncPosition`) — tens
  of minutes ahead — and did so again on every restart. That is why the first Star Wars film jumped
  three times. Prepared streams are now pinned to the first segment (`startPosition: 0`), and hls.js
  never catches up to a "live" edge.
- **Some films never started.** When the probe found no audio stream, FFmpeg aborted with
  `exit status 8` ("Aufbereitung abgebrochen") because `-map 0:a:0` is a hard requirement. The
  mappings are optional now (`0:v:0?`, `0:a:N?`).
- **A dropped upstream connection ended the film mid-way.** FFmpeg closes the playlist with
  `ENDLIST` in that case, which looks like a normal end: the end card appeared, or playback simply
  stopped. Playback now continues at that position with a fresh remux (at most twice).

### Changed
- **Films start much faster.** The same file was probed twice before playback — once for the
  audio-track menu, once inside the remux — measured at **6.7 s + 5.1 s** for a real film. The
  backend now picks the audio track (German by default, with a title fallback) in the probe it needs
  anyway, and probe results are cached for five minutes.

## [1.5.16] — 2026-10-23

### Fixed
- **Selecting a language above the recommendations still showed films of other languages.** The
  banner drew its candidates from the 30 best-rated films and filtered them by language *afterwards*.
  Measured on the real catalogue: **0 of those 30 were German**, so picking "DE" always fell back to
  the mixed list — which is why an English title appeared next to the DE selector. The language now
  filters the whole catalogue first (14,235 German titles), then the best-rated 120 of that language
  form the rotation.

  Note on what this list is: it ranks by the rating the **provider** reports, not by the IMDb chart.
  Those values are often the release year (or a flat 10.0), so the result is "the newest well-known
  titles of that language". A real IMDb ranking needs the title → IMDb id resolution for thousands of
  titles (network, one-time per title) — see `docs/OPEN-ITEMS.md`.

## [1.5.15] — 2026-10-23

### Fixed
- **Series occasionally stalled and then showed the end card** ("watch from the start / skip /
  close"). The end-of-episode guard compared the playback position with the duration ffprobe
  reported for the file. When that length is too short (common with these panels), the card appeared
  in the middle of an episode that was still playing. The guard now additionally requires that the
  buffer is exhausted — i.e. nothing is coming any more — and waits 2.5 s without progress.
- **A broken remux session ended in the error overlay mid-episode.** The player now continues with a
  fresh remux from the current position (at most twice) instead of aborting. For remux streams a
  fatal media error takes that path directly, so there is no buffer flush with a jump back either.
- **A stored position beyond the end restarted an episode as "finished".** The panel's metadata
  sometimes claims a shorter length than the file; a resume position at/after that point made FFmpeg
  produce an empty stream — the player stalled instantly. Such positions start over at 0 now.

### Changed
- **6,856 live entries named "NO EVENT STREAMING" no longer appear.** They are event placeholders
  the provider keeps in the catalogue without any stream behind them (13 % of all live entries, every
  sampled one fails with `badformat`). Live categories that only held such entries disappear with
  them.

## [1.5.14] — 2026-10-22

### Fixed
- **Live channels with Dolby sound (AC-3/E-AC-3) never started.** hls.js cannot demux E-AC-3 out of
  MPEG-TS and reports exactly that: `Unsupported EC-3 in M2TS`. Those errors are *not* fatal, so the
  player kept loading instead of trying another path — SRF 1 HD (E-AC-3) hung on the spinner while
  Hajduk TV (AAC) played. Such channels now go to FFmpeg, which copies the video and converts the
  audio to AAC. The live remux no longer copies AC-3/E-AC-3 at all, because its playlist is read by
  hls.js again.
- **Live playback stopped and jumped a few seconds back.** Two retry paths caused it: a fatal media
  error called `recoverMediaError()`, which flushes the buffer and restarts at the start of the
  current fragment (up to ~10 s back); and a network error reloaded from scratch, which falls back to
  the live sync point. Live media errors now switch to the FFmpeg path, network retries resume at the
  current position, and low-latency mode is off (these panels are plain HLS with ~10 s segments).
- **German could not be selected in the language menu above the home recommendations.** The list was
  built from the first 20,000 catalogue entries, and DE only appears later (14,235 titles). The whole
  catalogue is scanned now, which costs a few milliseconds.

## [1.5.13] — 2026-10-22

### Fixed
- **Live channels started from the home page or from search played no video.** Live catalog entries
  carry `extension: "ts"`, and opening a channel from a card passed that value on — so the backend
  resolved the channel as a `.ts` URL and handed **raw MPEG-TS** to hls.js, which cannot build a
  playlist from it. The Live tab worked because it passes no extension, which is why the failure
  looked intermittent.

  Measured on the affected panel (Hajduk TV):

  | request | response |
  |---|---|
  | without `ext` | `200` · `application/vnd.apple.mpegurl` · 1.2 KB (playable) |
  | `ext=ts` | `200` · `video/mp2t` · 15 MB (hls.js fails) |

  For live, the `ext` parameter is now ignored and the panel's preferred format is used (HLS); the
  frontend no longer sends an extension for live channels either.

  Side effect of the old behaviour: the open TS stream occupied the panel's single connection
  (`max_connections: 1`) and blocked further requests — one stuck channel could take the app down
  with it.

## [1.5.12] — 2026-10-22

### Added
- **A language picker for the recommendations banner.** Panels list the same title several times with
  a language prefix ("DE - …", "EN - …", "AT| …"), so the banner mixed them. A small selector in the
  top-right corner restricts it to one language and remembers the choice. The available prefixes are
  read from the panel's catalog (sampled), and the filtering happens server-side so the banner always
  has six films — an empty selection falls back to the unfiltered pool. The "Top rated" row stays
  mixed on purpose.

### Fixed
- **"End of series" appeared at the end of an episode that was not the last one.** Starting an episode
  from "Continue watching" on the home page dropped the series id, so the player could not resolve the
  next episode: no up-next banner, no random episode, and an end card claiming the series had ended
  (observed at South Park S25E2 although the panel delivers up to S28). The series id is passed along
  now, and when it is missing the series is looked up by exact title in the catalog, so older history
  entries work too. The chain crosses season boundaries (S25E6 → S26E1), and "End of series" appears
  only at the real end — where a random episode is the remaining choice.

## [1.5.11] — 2026-10-22

### Fixed
- **Live TV works again — and this time the cause is proven.** Panels answer a channel URL with a
  `302` to a CDN, and the delivered HLS playlist addresses its segments with root-relative paths
  (`/hls/<hash>/…`). The streaming proxy resolved those against the **originally requested** URL
  (the panel host) instead of the redirect target, so **every** segment request was answered with
  `403` and live playback failed for every channel.

  Measured on the affected panel (SRF 1 HD):

  | Segment requested from | Response |
  |---|---|
  | panel host | `403` · `text/html` · 0 bytes |
  | CDN host (redirect target) | `200` · `video/mp2t` · 9.6 MB |

  The proxy now resolves playlists against the response's effective URL, with a regression test
  covering root-relative and relative paths.

  This also explains why films and series kept working: FFmpeg follows redirects itself and never
  uses the playlist rewriter. The three hang scenarios fixed in 1.5.9 were real, but not this bug.
  The panel's one-connection limit (`max_connections: 1`) was ruled out: parallel segment fetches
  work fine.

## [1.5.10] — 2026-10-22

### Added
- **"Likes" directly under Home.** The watchlist moved up in the sidebar and is called "Likes" now —
  in the navigation, on the page, in its empty state and on the two detail buttons
  ("Like" / "Liked"). Internal names (route `/watchlist`, store field `favorites`) stay as they
  are; renaming them would touch routing and persisted data for no user-visible gain.
- **The "random episode" option is available wherever the next episode is offered.** It used to
  exist only on the end card; the "Up next" banner shown during the last 20 seconds has it too.

### Fixed
- **The next-episode chain no longer stops after "Play now".** That jump carried neither the series
  id nor the following episode, so the next episode had no up-next banner and no autoplay — and the
  end card claimed the series had ended. The player now resolves the next episode from the series
  when the request does not contain it, and passes the series id along.
- **Subtitle tracks are ordered German, then English**, following the UI language, and are labelled
  with the language name instead of the raw code ("Deutsch" instead of "ger").

## [1.5.9] — 2026-10-22

### Added
- **"Random episode" on the end card.** When an episode ends and BabyFlix offers the next one, there
  is now a third option: play a random other episode of the same series — across all seasons, and
  never the episode that just finished. The normal next-episode chain stays intact, so autoplay
  continues from the randomly picked episode onwards.

### Fixed
- **Live TV that hung instead of failing.** Three concrete causes:
  - The `ffprobe` that precedes the FFmpeg live remux had **no timeout**; a stalling channel could
    block it indefinitely and the player spun forever. It now runs with a 2 MB / 2 s probe window and
    a hard 6 s timeout (20 s for VOD) and is killed when it exceeds it — the conservative copy policy
    applies instead.
  - The streaming proxy **rewrote error responses into playlists**: an HTML 403/404 answering a
    `.m3u8` request came back as a "valid" playlist with status 200, so hls.js parsed garbage and the
    fallback logic could not react. Only successful responses are rewritten now; errors keep their
    status and body.
  - When FFmpeg died while preparing a stream, the segment route kept polling for 30 s for a file
    that would never appear. It now notices the ended process and reports its exit status
    immediately.

## [1.5.8] — 2026-10-20

### Added
- **Search results as a full grid.** Movies and series are no longer shown in a horizontal carousel
  where only a handful were visible and you had to page through with arrows: they are now a
  responsive grid with 60 hits per page, the total count in the header and a "Show more" button.
  Stations stay a carousel — they are channels, not posters.

### Fixed
- **A series or film page opens even when the provider sends no detail data.** If the panel answers
  `get_series_info` / `get_vod_info` with a web page instead of JSON (broken id, blocked
  user-agent, rate limit, expired session), the page used to end in a red error box although the
  title is in the catalog and playable. The route now falls back to the catalog entry and marks the
  response as incomplete; the detail page shows a hint that description and episodes are missing,
  and playback still works.
- **Non-JSON responses are now diagnosable.** The error reports the HTTP status, the content type
  and a 120-character excerpt of the body; before, it only said "not readable". On a parse failure
  the request is retried once with the known alternative user-agents (VLC, IPTV Smarters), because
  many panels block the browser one.

### Changed
- **The release workflow builds macOS first.** The matrix is limited to two parallel jobs, so both
  macOS targets finish before Linux and Windows start.

## [1.5.7] — 2026-10-17

### Fixed
- **Jumping to any position in a film now actually goes there.** Seeking was limited to the part
  FFmpeg had already remuxed, and the jump was silently clamped to the end of that range — asking
  for 2:00:00 could land at 26:00. When the target lies outside the prepared range, the remux is
  now restarted at that position (FFmpeg `-ss`, input seek) and playback continues from there.
  Everything that deals with time — display, timeline, buffer bar, progress saving, the end guard
  and the keyboard jumps — accounts for the offset, and the total length still comes from the
  backend rather than from the remaining part. Resuming from the history now starts the session at
  that position as well. While dragging, no restart happens (it would spawn one FFmpeg run per
  step); the restart happens on release. `clampToSeekable` is gone — it bent the jump instead of
  enabling it.

## [1.5.6] — 2026-10-17

### Changed
- **Dragging the timeline now seeks while you drag.** Previously only the preview moved and the
  player jumped when you let go, which made scrubbing feel sticky. The picture now follows the
  pointer, throttled to one seek every 200 ms — every seek costs a new HLS segment in the remux,
  so unthrottled scrubbing would stall playback. Releasing still seeks to the exact position.

### Removed
- **The two jump markers inside the progress bar** (start and two thirds). The latter was labelled
  "Skip ahead (two thirds)" — a fixed position that fits almost no film. `seekTo` and the
  `player.jumpIntro` / `player.jumpOutro` strings are gone with it.

## [1.5.5] — 2026-10-16

### Changed
- **The banner at the top of the home page now features a different set of films on every load.**
  It used to be the first six of the "Top rated" row — the same films every time. The row is now
  shuffled and a different handful is picked. The 9-second rotation between the featured films
  already existed; it just cycled through an unchanged selection.

### Fixed
- **A release year is no longer shown as an IMDb rating.** Some panels put the year into their
  `rating` field, which BabyFlix rendered as "★ 2016.0" — in the detail view even with a hard-coded
  *IMDb* label next to it. A value now only counts as a rating when it is plausible (0–10);
  otherwise the banner shows the year as a year and the detail view names the source correctly
  ("Panel rating" instead of "IMDb rating"). This affected the banner, the poster cards and the
  detail view.

## [1.5.4] — 2026-10-16

### Changed
- **One player instead of two: the native MPV engine has been removed.** Playback is now FFmpeg
  plus the platform webview, and nothing else. The whole engine is gone — `mpv.rs` (1050 lines),
  `embed.rs` (456), the `PlayerShell` UI (1179), the `/api/mpv/*` routes, the "Playback engine"
  switch in Settings and the `playerEngine` store field (~3500 lines in total). Consequences:
  **nothing has to be installed next to BabyFlix** any more (the "install MPV" hint is gone), the
  macOS always-on-top video window that had to be docked over the app window is gone, and there is
  one player UI instead of two that carried the same controls twice.
- **The copy-vs-transcode decision now follows what the webview can really decode** instead of a
  fixed codec list. The UI probes the running webview once (`MediaSource.isTypeSupported` plus
  `mediaCapabilities.decodingInfo`) and reports the result to the backend, which then copies
  whatever is decodable: AC-3/E-AC-3 audio is passed through instead of being re-encoded to AAC,
  and HEVC is re-encoded only where the platform cannot handle it. Without a usable report the old
  conservative policy applies, so a missing probe can never make playback worse.
- **The categories of movies, series and live TV moved into a collapsible second sidebar**
  (search on top, categories below) instead of a horizontal chip row and a dropdown. The collapsed
  state is persisted.
- **Continue watching lists each series once** — the most recent episode instead of every started
  one. The history itself stays complete, because the detail page needs it for the per-episode
  progress bars. Removing a series card forgets that series as a whole.

### Added
- **Subtitles for VOD.** Text subtitle tracks are extracted to WebVTT in a dedicated FFmpeg run
  and offered in the subtitle menu (previously they were stripped). Image subtitles (PGS/VOBSUB)
  cannot be represented this way and are skipped. A failed extraction leaves playback untouched.
- **Live fallback for panels that only deliver raw MPEG-TS.** When the direct attempt fails, FFmpeg
  converts the channel on the fly and the player follows its rolling HLS playlist. HLS panels are
  unaffected. Live sessions get a 30-minute idle grace instead of 2 minutes.
- **"Random episode" button** on the series detail page, between the play button and the
  trailer/watchlist row. It skips the last watched episode whenever an alternative exists.
- **Adult-content filter** (Settings, on by default): category names such as Adult/XXX/Erotik are
  hidden from the home page, movies, series, live TV, search and the category pickers. Only
  categories are matched, never single titles.
- **Playback diagnostics** in Settings: a collapsible card showing the probed codec/container
  support and the decision of the last remux (copied or re-encoded, and which codec caused it).
- `POST /api/capabilities` (webview report) and `POST /api/subs` (subtitle extraction).

### Fixed
- **Coming back from a detail page keeps your position in the list.** `useScrollMemory` read
  `window.scrollY`, but the app scrolls inside an inner container, so it never worked. It now
  tracks the real container and saves continuously instead of only on unmount — by then the list
  has already shrunk and the browser has clamped the value.
- The MPV IPC test spawned `/bin/false`, which does not exist on macOS (it is `/usr/bin/false`
  there). The test therefore always failed locally while CI on Linux stayed green.

## [1.5.3] — 2026-10-15

### Fixed
- **"MPV could not start" on macOS is now rare — and diagnosable when it happens.** The wait for
  MPV's IPC socket was a hard 6 s, which a cold *first* launch can exceed (Homebrew's binary is
  checked by Gatekeeper the first time it runs). It is now 15 s, and
  `BABYFLIX_MPV_IPC_TIMEOUT` (seconds) raises it without a rebuild.
- **A start that MPV refuses is retried with conservative options.** If the full option set fails
  (`--vo`, `--hwdec`, `--profile=high-quality` — e.g. an MPV build or driver that rejects one of
  them), BabyFlix starts MPV a second time with platform defaults and a short socket path in the
  temp directory (macOS caps socket paths at 104 bytes). Playback therefore survives a refused
  option or an unusable profile directory instead of dying with an error dialog.
- The failure dialog no longer stops at *"mpv IPC endpoint was not reachable"*. It reports every
  attempt — whether MPV **died** during startup (with its exit status) or **kept running** without
  opening a socket — plus the MPV binary, its version and the tail of `mpv.log`, so a screenshot
  pinpoints the cause.

### Added
- MPV writes its own log next to the profile (`mpv.log`); `/api/health` reports `mpv`,
  `mpv_version`, `mpv_log` and `mpv_degraded` (why a start needed the fallback).

## [1.5.1] — 2026-10-12

### Fixed
- Windows build: `RawWindowHandle::Xlib`'s window id is a 32-bit `c_ulong` there, so the
  host-handle match arms produced different integer widths. All arms now cast to `u64`.
  Linux and macOS were unaffected.

## [1.5.0] — 2026-10-12

### Changed
- **MPV is now the default playback engine and renders inside the BabyFlix window** (`mpv --wid`):
  one window, no second player to manage, focus stays where you expect it. Fresh installs and
  existing profiles (store migration v3) both start in MPV; the webview player remains as the
  automatic fallback when MPV is not installed.
- **New player chrome** (replaces the old overlay). An HTML overlay can never sit on top of a
  native surface — the video would always cover it — so the controls now live in a real header and
  transport bar *around* the video stage: poster + title header with an engine badge, fullscreen
  and close, a wide timeline with hover preview and second-precision scrubbing, and a footer with
  skip-back / play / skip-forward, volume slider, speed menu, audio and subtitle pickers, keyboard
  help, always-on-top and fullscreen.
- End-of-episode card reworked for the native engine: the next episode is resolved from the series
  itself (no pre-computed hint needed), 10 s countdown, *Play now*, *Replay*, *Stop auto-play*, and
  the countdown resets per session.
- Playback preferences (volume, speed, muted, always-on-top) persist across sessions via
  `localStorage`; *Reset playback settings* in the shortcut popover restores the defaults.
- Menus stay readable above the native surface: while a popover is open the stage reports a
  narrower rectangle (measured against the popover) so MPV's video is never drawn over it. The
  picture widens back the moment the menu closes, and `H` gives the same space back to the video.
- The end-of-episode card knows the difference between an episode and a live stream: a dropped
  live channel shows *Stream ended* instead of *Episode finished*.

### Added
- `POST /api/mpv/stage` — the UI reports the video rectangle in device pixels and its visibility;
  the backend creates/repositions the native surface, keeps it hidden until playback actually
  starts and follows window move/resize/scale-factor changes.
- Own-window fallback for platforms without native child windows (macOS, Wayland): MPV runs
  borderless and always-on-top, docked onto the stage rectangle via `--geometry`, with a header
  hint that the video lives in its own window.
- Linux: `GDK_BACKEND=x11` is set automatically so Wayland sessions get XWayland and real embedding
  (opt out with `GDK_BACKEND=wayland`). `BABYFLIX_MPV_EMBED=0` disables embedding entirely and
  restores MPV's own OSC.
- New shortcuts for the shell: `H` toggles the chrome, `T` always-on-top, `N` next episode,
  `,` / `.` speed, `0`–`9` jump to the tenths, `Shift` + arrows skip 30 s.

### Fixed
- Timeline scrubbing no longer fights the 250 ms polling loop (local scrub state while dragging,
  seek on release); the hover tooltip shows the exact target time.
- The native surface is destroyed together with the MPV process — no orphan window stays behind
  after closing the player.

## [1.4.0] — 2026-10-12

### Added
- **Native MPV engine (optional).** BabyFlix can hand playback to a real **MPV process** instead of
  the embedded webview player: hardware decoding for every format without re-encoding, HDR tone
  mapping, frame-exact seeking and all audio/subtitle tracks exactly as the provider delivers them.
  Switch in **Settings → Playback → Playback engine**; the default stays *Webview (default)*.
- **MPV remote control.** MPV renders in its own window, the BabyFlix window becomes the remote:
  play/pause, ±10 s, draggable timeline with scrub preview and time tooltip, volume, mute,
  0.5×–2× speed, audio/subtitle track picker, *always on top*, fullscreen, the end-of-episode card
  with auto-next and the full keyboard shortcut set — mirroring the webview player.
- **MPV detection.** The backend reports the MPV binary it found (`/api/health`), and Settings shows
  the path or an install hint (`sudo apt install mpv` · `brew install mpv` · `winget install mpv`).
- If MPV fails to start, the overlay shows the reason and offers a one-click switch back to Webview.

### Changed
- Both engines now start from the same resolved stream URL (single `play_url` helper), so the
  transcode fallback and provider limits apply identically.

### Fixed
- The end-card countdown no longer updates state while rendering (React warning); the automation
  runs from its own timer and the episode switch happens in the tick.

## [1.3.0] — 2026-10-11

### Added
- **End-of-episode card with countdown.** When an episode ends, the player now shows a card with
  the next episode (poster, season/episode, series title), a **10-second countdown** and the
  actions *Play now*, *Stop automatic* and *Close*. For the last episode of a series it offers
  *Replay* instead. The countdown only starts when *Autoplay next episode* is enabled in
  Settings → Playback — otherwise the card simply waits for a click.
- **Rebuilt seek bar.** The timeline is a real slider: drag the handle anywhere (the target time is
  previewed while you scrub), hover for a time tooltip, and the track now shows the filled progress
  plus the buffered part behind it and two quick-jump markers (start / two-thirds). Double-clicking
  the left or right half of the video jumps −10 s / +10 s, with the amount flashed on screen.
- **Playback speed** selection (0.5× to 2×) in the track panel and a **keyboard shortcut overview**
  via `?` (or the keyboard button in the control bar).
- **More keyboard control:** `0`–`9` jump to a tenth of the episode, `Space`/`K` play-pause,
  `←`/`→` 10 s, `Shift`+`←`/`→` 30 s, `↑`/`↓` volume, `M` mute, `F` fullscreen, `Home`/`End`
  start/end, `Esc` close (card › panel › player).

### Fixed
- **Seeking can no longer land in a dead spot.** Every jump is clamped to the range the video
  actually reports as seekable, so seeking near the end no longer leaves the player stuck.
- **The progress bar no longer stays empty** when the remux backend reports no duration: the
  length is now also taken from the video element, so track, handle and tooltip keep working.
- The *Up next* banner hides while the track panel or the shortcut overview is open, and the seek
  bar uses a proper focus ring instead of the browser's default outline.

## [1.2.0] — 2026-10-11

### Added
- **Automatic next episode.** When an episode finishes, BabyFlix now starts the next one
  automatically — including across a season boundary. The player also shows an **Up next**
  banner in the last 20 seconds with *Play now* and *Skip*; the existing *Autoplay next episode*
  setting in Settings → Playback still controls the automatic behaviour.
- **Last watched episode is highlighted.** In a series, the episode list marks the episode you
  watched most recently (accented card, *Last watched* badge, progress bar per episode) and the
  series page opens on that episode's season. The main button becomes
  **Resume: S1 · E2** and continues that episode where you left off; the episode list header
  shows which episode that is.

### Fixed
- **Episodes now start playing on their own when they are chained automatically.** The player
  explicitly starts the source once metadata is ready, so an auto-advanced episode never sits
  there paused.
- **More reliable end-of-episode detection.** Some remuxed streams (FFmpeg HLS) never fire the
  video's `ended` event; playback stalling at the very end is now detected as well, which is what
  used to leave series stuck on the last frame.

## [1.1.0] — 2026-10-09

### Added
- **FFmpeg is provisioned automatically.** If no system FFmpeg is found, BabyFlix downloads a
  static **FFmpeg + FFprobe** for the current platform (Windows/Linux/macOS, x64 + Apple
  Silicon) on first start and stores it in the app data folder (`bin/`), then uses it for VOD
  remux. **macOS users no longer need Homebrew.** A system install (including
  Homebrew/MacPorts paths) is still preferred, and `BABYFLIX_FFMPEG` / `BABYFLIX_FFPROBE`
  override everything. The binaries are GPL FFmpeg, fetched directly from the upstream
  `ffmpeg-static` release at runtime (not redistributed by BabyFlix); the app only invokes it
  as a separate process. One-time download (~18–28 MB per binary), cached afterwards.
- When FFmpeg is not ready yet, playing a title now tells the user it is being set up and
  retries the download in the background instead of failing outright.

## [1.0.10] — 2026-10-09

### Fixed
- **macOS: nothing played at all** (endless spinner, then nothing) while Windows was fine. The app
  looked for FFmpeg/FFprobe with the Windows-only `where` command, so **no** binary was ever found
  on macOS/Linux and every movie/series failed to remux. Lookup now uses the
  `BABYFLIX_FFMPEG` / `BABYFLIX_FFPROBE` overrides, a binary next to the app, `PATH` **and the
  usual install locations** (`/opt/homebrew/bin`, `/usr/local/bin`, `/opt/local/bin`), which also
  covers Apple-Silicon Homebrew when the app is started from Finder (minimal `PATH`).
- **macOS: plain-HTTP playback** – added App Transport Security + local-network exemptions
  (`src-tauri/Info.plist`) so the webview may reach the local proxy and the IPTV panel over HTTP.
  WebView2 on Windows never needed them, which is why only macOS was affected.
- **No endless spinner any more**: playback errors are bounded and shown – the player now displays
  the real reason plus a *Retry* button instead of spinning forever.

### Added
- **FFmpeg status in the app**: `/api/health` reports the resolved FFmpeg/FFprobe paths and
  Settings shows a warning banner with install instructions when FFmpeg is missing.

## [1.0.9] — 2026-10-06

### Fixed
- The player **track menu** now always shows audio tracks for movies and series: VOD is always
  remuxed, and the stream/audio info is returned from the same FFprobe pass (fewer server
  connections, important for lines with a single connection).

## [1.0.8] — 2026-10-06

### Fixed
- Remuxed streams now show the **correct total length** (from FFprobe) instead of the growing
  HLS length, so the seek bar and time display are right.

### Added
- When the interface language is **German**, remuxed titles automatically start with the
  **German audio track** if the file has one.

## [1.0.7] — 2026-10-06

### Added
- **FFmpeg remux**: movies/series in containers the browser cannot play (e.g. **MKV**) are
  automatically remuxed to HLS on the fly, so they play in-app (with seeking). FFmpeg is
  auto-detected on the system.
- **Audio track selection** for remuxed streams (via FFmpeg).

### Fixed
- Many titles (especially MKV) that previously showed a black screen with no tracks now play.

## [1.0.6] — 2026-10-06

### Added
- **Watchlist**: a new sidebar tab listing everything you saved via “Add to watchlist”.
- **Category search**: filter the category list for movies/series, plus a searchable live-TV
  category picker.
- **Player track selection**: choose **audio**, **subtitle** and **video quality** tracks (HLS)
  and embedded subtitles for native playback — useful when a file has multiple tracks.

### Changed
- Watchlist entries now store title/poster, so the list renders instantly.

## [1.0.5] — 2026-10-06

### Changed
- **Redesigned the detail view** for movies and series: larger hero backdrop, a big poster card,
  a highlighted IMDb rating badge, genre pills, an overview section, director/cast chips and a
  nicer episode list with a season picker.

## [1.0.4] — 2026-10-05

### Fixed
- Detail header/backdrop is no longer empty: if there is no (or a broken) backdrop image, the
  poster is shown as a blurred background instead.

## [1.0.3] — 2026-10-05

### Changed
- The **server URL must now be entered with the full protocol** (`http://` or `https://`);
  BabyFlix no longer adds it automatically.

### Fixed
- Long titles on the detail page now wrap instead of being clipped.
- Zero/unknown durations are no longer shown as `0`.

## [1.0.2] — 2026-10-05

### Added
- **Update button in the top bar** (next to the library reload) that appears automatically
  when a new version is available and installs it with one click.

### Changed
- The update check now also runs periodically (every 6 hours).

## [1.0.1] — 2026-10-05

### Changed
- **Login screen:** replaced the diagnostics button with a **DE/EN language switch** that works
  before signing in.
- Moved the **connection diagnosis** into **Settings**.

## [1.0.0] — 2026-10-05

Initial release.

### Features
- **Xtream Codes** login (server URL + username + password) with automatic
  HTTP/HTTPS fallback, multiple user agents and a built-in connection diagnosis.
- **M3U playlist** login as a fallback for providers that block the Xtream API.
- **Movies, series and live TV** with categories, sorting and full-text search.
- **Automatic posters** (from the panel and from IMDb) and **key-free IMDb ratings**.
- **HLS player** with fullscreen, seeking, volume and keyboard shortcuts.
- **EPG** (now / next) for live channels.
- **Continue watching** (local watch progress).
- **German / English** interface with a language switch.
- Remembered login (cleared only when the account is removed).
- Windows installer (**NSIS `.exe`** and **MSI**); macOS and Linux via CI.
- **Automatic updates** from GitHub Releases (Tauri updater).

### Legal
BabyFlix provides no content. It is a player for your own authorized IPTV access.
IMDb data is used for personal, non-commercial purposes only.
