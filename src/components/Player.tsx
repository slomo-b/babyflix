import { useCallback, useEffect, useRef, useState } from "react";
import Hls from "hls.js";
import {
  ChevronLeft,
  Keyboard,
  Loader2,
  Maximize,
  Minimize,
  Pause,
  Play,
  RotateCcw,
  Settings2,
  Shuffle,
  SkipBack,
  SkipForward,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import { API_BASE, playerUrl } from "../lib/api";
import { api } from "../lib/api";
import { linuxCodecsMissing } from "../lib/capabilities";
import { useStore, PlayNext } from "../lib/store";
import { fmtTime, fmtTimeClock } from "../lib/format";
import { useLang, useT } from "../lib/i18n";

interface TrackInfo {
  name: string;
  lang?: string;
}
interface LevelInfo {
  height?: number;
  bitrate?: number;
}

const LANGS: Record<string, string> = {
  de: "Deutsch",
  en: "English",
  fr: "Français",
  es: "Español",
  it: "Italiano",
  nl: "Nederlands",
  pl: "Polski",
  tr: "Türkçe",
  ru: "Русский",
  ar: "العربية",
  pt: "Português",
  sv: "Svenska",
  da: "Dansk",
  cs: "Čeština",
  el: "Ελληνικά",
};

function langName(code?: string): string {
  if (!code) return "";
  return LANGS[code.toLowerCase().slice(0, 2)] || code.toUpperCase();
}

/** Countdown am Folgenende, bevor automatisch die nächste Folge startet. */
const END_COUNTDOWN = 10;

/**
 * Menü-Indizes ab hier gehören zu den aus dem Film extrahierten Untertiteln,
 * nicht zu den Spuren, die hls.js aus dem Manifest kennt.
 */
const NATIVE_SUB_BASE = 100;

/** Text-Untertitel-Codecs, die FFmpeg nach WebVTT wandeln kann. */
const TEXT_SUB_CODECS =
  /^(subrip|srt|ass|ssa|mov_text|webvtt|text|microdvd|jacosub|sami|stl|subviewer|vtt)/i;

/**
 * Beim Ziehen an der Zeitleiste höchstens alle 200 ms springen. Jeder Sprung in
 * einem HLS-Remux kostet ein neues Segment; zu viele pro Sekunde würden ihn
 * ausbremsen. Dazwischen wandert nur die Vorschau.
 */
const DRAG_SEEK_MS = 200;

/** Tastenkürzel-Übersicht: Taste → i18n-Schlüssel. */
const SHORTCUTS: [string, string][] = [
  ["Space", "player.kPlay"],
  ["← / →", "player.k10"],
  ["⇧ + ← / →", "player.k30"],
  ["↑ / ↓", "player.kVol"],
  ["M", "player.kMute"],
  ["F", "player.kFull"],
  ["0–9", "player.kTenth"],
  ["Home / End", "player.kStartEnd"],
  ["Esc", "player.kEsc"],
];

// Containers the webview can play directly (not used for VOD: we always remux there).

export function Player() {
  const appLang = useLang((s) => s.lang);
  const t = useT();
  const current = useStore((s) => s.current);
  const stop = useStore((s) => s.stop);
  const play = useStore((s) => s.play);
  const saveHistory = useStore((s) => s.saveHistory);
  const history = useStore((s) => s.history);
  const autoplayNext = useStore((s) => s.autoplayNext);

  const videoRef = useRef<HTMLVideoElement>(null);
  const wrapRef = useRef<HTMLDivElement>(null);
  const hlsRef = useRef<Hls | null>(null);
  /** Playlist der laufenden Vorbereitung - dient als Lebenszeichen beim Pausieren. */
  const playlistRef = useRef<string | null>(null);
  const remuxRef = useRef(false);
  const remuxTokenRef = useRef<string | null>(null);
  const hideTimer = useRef<number | null>(null);
  const lastSave = useRef(0);
  const autoAudioRef = useRef(false);

  const [playing, setPlaying] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(false);
  const [showControls, setShowControls] = useState(true);
  const [duration, setDuration] = useState(0);
  const [position, setPosition] = useState(0);
  const [volume, setVolume] = useState(1);
  const [muted, setMuted] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);

  // track selection
  const [tracksOpen, setTracksOpen] = useState(false);
  const videoAspect = useStore((s) => s.videoAspect);
  const setVideoAspect = useStore((s) => s.setVideoAspect);
  /** Waagerechte Korrektur fuer ein erzwungenes Seitenverhaeltnis (verzogene Filme). */
  const [scaleX, setScaleX] = useState(1);
  const ASPECTS: { key: string; label: string; ratio?: number }[] = [
    { key: "original", label: t("player.aspectOriginal") },
    { key: "16:9", label: "16:9", ratio: 16 / 9 },
    { key: "4:3", label: "4:3", ratio: 4 / 3 },
    { key: "2.39", label: "2.39:1", ratio: 2.39 },
    { key: "fill", label: t("player.aspectFill") },
    { key: "zoom", label: t("player.aspectZoom") },
  ];
  const forcedRatio = ASPECTS.find((a) => a.key === videoAspect)?.ratio;
  const [audioTracks, setAudioTracks] = useState<TrackInfo[]>([]);
  const [audioIndex, setAudioIndex] = useState(-1);
  const [subtitleTracks, setSubtitleTracks] = useState<TrackInfo[]>([]);
  const [subtitleIndex, setSubtitleIndex] = useState(-1);
  /**
   * Aus dem Film extrahierte Text-Untertitel (WebVTT). Sie werden als echte
   * `<track>`-Elemente angehängt; Indizes im Menü liegen deshalb ab
   * `NATIVE_SUB_BASE`, damit sie mit den hls.js-Spuren nicht kollidieren.
   */
  const [subTrax, setSubTrax] = useState<{ url: string; label: string; lang?: string }[]>([]);
  const [levels, setLevels] = useState<LevelInfo[]>([]);
  const [levelIndex, setLevelIndex] = useState(-1);

  // remux (FFmpeg) options
  const [remuxAudio, setRemuxAudio] = useState(0);
  const [forceRemux, setForceRemux] = useState(false);
  /**
   * Video neu encodieren statt kopieren. Nur als Rueckfall: eine Kopie ist 76x
   * schneller (gemessen), aber manche Geraete stellen 10-bit-HEVC nicht dar.
   */
  const [forceTranscode, setForceTranscode] = useState(false);
  /**
   * Stream that had to be handed to FFmpeg because the panel only delivers raw
   * MPEG-TS for live. Keyed by stream, so a new channel starts with a direct
   * attempt again instead of inheriting the fallback.
   */
  const [liveRemuxFor, setLiveRemuxFor] = useState<string | null>(null);
  /**
   * Film-Sekunde, an der die laufende Remux-Session beginnt. Springt man
   * ausserhalb des bereits aufbereiteten Bereichs, wird der Remux dort neu
   * gestartet (`ffmpeg -ss`) statt den Sprung zu klemmen - nur so ist jede
   * Position im Film erreichbar.
   */
  const desiredOffset = useRef<{ key: string; at: number } | null>(null);
  const offsetRef = useRef(0);
  /** Zähler, der den Ladeeffekt für einen Neustart an der Zielstelle auslöst. */
  const [seekNonce, setSeekNonce] = useState(0);

  // last low-level failure message, shown in the error overlay so a broken stream is debuggable
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  // bumping this re-runs the load effect (retry button)
  const [reloadKey, setReloadKey] = useState(0);
  // Automatisches Weiterspielen am Episodenende: `autoOff` schaltet es für die
  // gerade laufende Folge ab (Knopf im „Als Nächstes"-Band).
  const [autoOff, setAutoOff] = useState(false);
  const autoOffRef = useRef(false);

  // Endkarte („Nächste Folge") am Episodenende + Automatik-Countdown.
  const [endMode, setEndMode] = useState<null | "next" | "done">(null);
  /** Lädt gerade eine Zufallsfolge für die Endkarte? */
  const [randomBusy, setRandomBusy] = useState(false);
  /**
   * Nächste Folge, wenn `current.next` fehlt - das passiert nach „Jetzt
   * abspielen", weil dieser Sprung die Kette nicht kennt. Wird aus der
   * Serien-Detailantwort nachgeladen.
   */
  const [resolvedNext, setResolvedNext] = useState<PlayNext | null>(null);
  const nextEp = current?.next ?? resolvedNext;
  /**
   * Serien-ID, auch wenn der Auftrag keine mitbringt. Ältere Verlaufseinträge
   * (oder „Weiterschauen") haben keine - dann wird die Serie über den exakten
   * Titel im Katalog gesucht, damit „Als Nächstes" und die Zufallsfolge
   * trotzdem funktionieren.
   */
  const [inferredSeriesId, setInferredSeriesId] = useState<string | null>(null);
  // A downloaded episode belongs to its series just like a streamed one; without
  // this the end card never offers the next episode.
  const seriesId =
    current?.kind === "series" || current?.kind === "local"
      ? (current.seriesId ?? inferredSeriesId ?? null)
      : null;
  const [endIn, setEndIn] = useState(0);
  const endTickRef = useRef<number | null>(null);
  const endInRef = useRef(0);
  const endShownRef = useRef(false);
  const showEndRef = useRef<() => void>(() => {});

  // Zeitleiste: eigener Zeiger statt <input type="range">.
  const [hoverPct, setHoverPct] = useState<number | null>(null);
  const [dragging, setDragging] = useState(false);
  const draggingRef = useRef(false);
  /** Zeitpunkt des letzten Zwischensprungs beim Ziehen (Drosselung). */
  const lastDragSeek = useRef(0);
  const [bufferedPct, setBufferedPct] = useState(0);
  const [speed, setSpeed] = useState(1);
  const speedRef = useRef(1);
  const [helpOpen, setHelpOpen] = useState(false);
  const [flash, setFlash] = useState<string | null>(null);
  const flashTimer = useRef<number | null>(null);

  const streamKey = current ? `${current.kind}:${current.id}` : "";

  // Erzwungenes Seitenverhaeltnis: das Video bleibt object-contain, wir stauchen/
  // strecken es waagerecht um das Verhaeltnis Ziel/Bild. So wird z. B. eine
  // anamorphe Aufnahme (2:1) auf 16:9 korrigiert, ohne den Bildausschnitt zu
  // beschneiden.
  useEffect(() => {
    const v = videoRef.current;
    if (!v) return;
    const apply = () => {
      if (!forcedRatio || !v.videoWidth || !v.videoHeight) {
        setScaleX(1);
        return;
      }
      const k = forcedRatio / (v.videoWidth / v.videoHeight);
      setScaleX(Number.isFinite(k) && k > 0 ? k : 1);
    };
    apply();
    v.addEventListener("loadedmetadata", apply);
    v.addEventListener("resize", apply);
    return () => {
      v.removeEventListener("loadedmetadata", apply);
      v.removeEventListener("resize", apply);
    };
  }, [forcedRatio, streamKey]);

  const cleanup = useCallback(() => {
    hlsRef.current?.destroy();
    hlsRef.current = null;
  }, []);

  const resetTracks = useCallback(() => {
    setAudioTracks([]);
    setAudioIndex(-1);
    setSubtitleTracks([]);
    setSubtitleIndex(-1);
    setLevels([]);
    setLevelIndex(-1);
    setTracksOpen(false);
  }, []);

  // reset per-stream options when the stream changes
  useEffect(() => {
    setRemuxAudio(0);
    setForceRemux(false);
    setForceTranscode(false);
    autoAudioRef.current = false;
    autoOffRef.current = false;
    setAutoOff(false);
    setEndMode(null);
    setEndIn(0);
    endInRef.current = 0;
    endShownRef.current = false;
    setHoverPct(null);
    setDragging(false);
    draggingRef.current = false;
    setBufferedPct(0);
    setFlash(null);
    if (endTickRef.current !== null) {
      window.clearInterval(endTickRef.current);
      endTickRef.current = null;
    }
  }, [streamKey]);

  // Die Vorbereitung wird nach 30 Minuten ohne Zugriff verworfen. Wer länger
  // pausiert, verliert sie - deshalb fragen wir die Playlist minütlich ab,
  // solange der Player offen ist und steht.
  useEffect(() => {
    const id = window.setInterval(() => {
      const v = videoRef.current;
      const url = playlistRef.current;
      if (!url || !v || !v.paused) return;
      void fetch(url, { cache: "no-store" }).catch(() => undefined);
    }, 60_000);
    return () => window.clearInterval(id);
  }, [streamKey]);

  // Tempo auf das Video übertragen – auch nach einem Streamwechsel.
  useEffect(() => {
    speedRef.current = speed;
    const v = videoRef.current;
    if (v) v.playbackRate = speed;
  }, [speed, streamKey]);

  // Echte Episodenlänge (vom Backend geprobt) für den Enden-Wächter bereithalten:
  // Bei HLS-„event"-Streams meldet das Video-Element bis zum Schluss „Infinity".
  const durRef = useRef(0);
  useEffect(() => {
    durRef.current = duration;
  }, [duration]);

  // load stream
  useEffect(() => {
    const video = videoRef.current;
    if (!current || !video) return;

    // Wo diese Session beginnt: eine offene Sprung-Anforderung (Remux-Neustart
    // mitten im Film) oder der Fortsetzungszeitpunkt aus dem Verlauf.
    const resume = history.find((h) => h.key === current.historyKey);
    // Ein ausdrücklich gesetzter Start (auch 0) gewinnt gegen den Verlauf –
    // so lässt sich ein Film bewusst von vorn beginnen.
    const explicitStart =
      typeof current.startAt === "number" ? Math.max(0, current.startAt) : undefined;
    const resumeAt =
      explicitStart !== undefined
        ? explicitStart
        : resume && resume.position > 10
          ? resume.position
          : 0;
    const wanted = desiredOffset.current;
    const seekAt = wanted && wanted.key === streamKey ? wanted.at : resumeAt;

    setError(false);
    setErrorMsg(null);
    setLoading(true);
    setPosition(seekAt);
    setDuration(0);
    resetTracks();
    setSubTrax([]);
    cleanup();
    let cancelled = false;
    let sessionToken: string | null = null;
    let remuxErr: string | null = null;
    /** Wie oft diese Wiedergabe nach einem Abbruch neu aufgesetzt wurde. */
    let remuxRestarts = 0;

    const ext = (current.ext || "").toLowerCase();
    const isVod = current.kind !== "live";
    // Always remux VOD so every container/codec plays and all tracks are available.
    // Live is handed to FFmpeg only when the direct attempt failed (`liveRemuxFor`).
    const liveRemux = !isVod && liveRemuxFor === streamKey;
    const wantRemux = isVod || liveRemux;
    remuxRef.current = wantRemux;

    const directUrl = playerUrl(current.kind, current.id, current.ext);

    /**
     * Wiedergabe erst starten, wenn hls.js auch die Tonspur angehaengt hat.
     *
     * Ruft man video.play() schon beim loadedmetadata, beginnt WebKit mit Bild
     * ohne Ton - und bleibt stumm, bis man spult oder neu laedt. Deshalb warten
     * wir auf BUFFER_APPENDED fuer audio (und video) und starten dann; nach 1,5 s
     * wird notfalls trotzdem gestartet, damit streams ohne Tonspur nicht haengen.
     */
    let audioAppended = false;
    let videoAppended = false;
    let playRequested = false;
    let playTimer: number | null = null;
    const finishPlay = () => {
      if (playTimer !== null) {
        window.clearTimeout(playTimer);
        playTimer = null;
      }
      const p = video.play();
      if (p && typeof p.catch === "function") p.catch(() => {});
    };
    const maybePlay = () => {
      if (!playRequested) return;
      if (!hlsRef.current || (audioAppended && videoAppended)) {
        finishPlay();
        return;
      }
      if (playTimer === null) {
        playTimer = window.setTimeout(finishPlay, 1500);
      }
    };
    const requestPlay = () => {
      playRequested = true;
      maybePlay();
    };

    const setupHls = (src: string, onFatal: () => void, prepared = false) => {
      const hlsOptions = {
        // These panels deliver plain HLS with ~10 s segments and a 12 s target
        // duration - low-latency mode is meant for LL-HLS and only makes the
        // player chase the live edge (stalls and jumps back).
        lowLatencyMode: false,
        // A stream prepared by our own FFmpeg is written as fast as the network
        // allows - 11-24x realtime in a measurement. hls.js then sees a growing
        // "live" playlist and starts at its edge (hls.js: `liveSyncPosition`),
        // which is tens of minutes into the film, and repeats that on every
        // restart. `startPosition: 0` pins it to the first segment instead.
        startPosition: prepared ? 0 : -1,
        // Never jump forward to catch up with a "live" edge - neither for a
        // prepared film nor for a channel. hls.js >= 1.7 rejects
        // `liveMaxLatencyDurationCount` unless `liveSyncDurationCount` is set
        // explicitly as well ("Illegal hls.js config"), so pin both.
        liveSyncDurationCount: 3,
        liveMaxLatencyDurationCount: Infinity,
        backBufferLength: 90,
        maxBufferLength: 30,
        enableWorker: true,
      };
      let hls: Hls;
      try {
        hls = new Hls(hlsOptions);
      } catch (e) {
        // hls.js throws on options it rejects (it did on 1.5.17 with
        // `liveMaxLatencyDurationCount`), which killed playback completely. A bad
        // tuning option must never cost the viewer the film.
        console.warn("hls.js rejected its config, using defaults", e);
        hls = new Hls({ lowLatencyMode: false, startPosition: prepared ? 0 : -1 });
      }
      hlsRef.current = hls;
      const refreshTracks = () => {
        setAudioTracks((hls.audioTracks || []).map((a) => ({ name: a.name || a.lang || "Audio", lang: a.lang })));
        setAudioIndex(hls.audioTrack ?? -1);
        setSubtitleTracks(
          (hls.subtitleTracks || []).map((s) => ({ name: s.name || s.lang || "Subtitle", lang: s.lang }))
        );
        setSubtitleIndex(hls.subtitleTrack ?? -1);
        setLevels((hls.levels || []).map((l) => ({ height: l.height, bitrate: l.bitrate })));
      };
      hls.attachMedia(video);
      hls.on(Hls.Events.MEDIA_ATTACHED, () => hls.loadSource(src));
      hls.on(Hls.Events.MANIFEST_PARSED, refreshTracks);
      hls.on(Hls.Events.AUDIO_TRACKS_UPDATED, refreshTracks);
      hls.on(Hls.Events.SUBTITLE_TRACKS_UPDATED, refreshTracks);
      hls.on(Hls.Events.LEVELS_UPDATED, refreshTracks);
      hls.on(Hls.Events.SUBTITLE_TRACK_SWITCH, () => setSubtitleIndex(hls.subtitleTrack));
      hls.on(Hls.Events.AUDIO_TRACK_SWITCHED, () => setAudioIndex(hls.audioTrack));
      hls.on(Hls.Events.LEVEL_SWITCHED, () => setLevelIndex(hls.autoLevelEnabled ? -1 : hls.currentLevel));
      hls.on(Hls.Events.BUFFER_APPENDED, (_e, data) => {
        if (data.type === "audio") audioAppended = true;
        if (data.type === "video") videoAppended = true;
        maybePlay();
      });
      let networkRetries = 0;
      let mediaRetries = 0;
      hls.on(Hls.Events.ERROR, (_e, data) => {
        // hls.js cannot demux AC-3/E-AC-3 audio from MPEG-TS ("Unsupported EC-3 in
        // M2TS"). Those failures are *not* fatal and repeat for every fragment, so
        // such a channel would spin forever. FFmpeg demuxes it and converts the
        // audio to AAC.
        if (!isVod && !liveRemux && data.details === Hls.ErrorDetails.FRAG_PARSING_ERROR) {
          setLiveRemuxFor(streamKey);
          return;
        }
        if (!data.fatal) return;
        // Live: a media-error recovery flushes the buffer and restarts at the
        // beginning of the fragment - on screen that is "stops and goes back a few
        // seconds". Hand the channel to FFmpeg instead, which starts at the live
        // edge without touching the buffer.
        if (!isVod && !liveRemux && data.type === Hls.ErrorTypes.MEDIA_ERROR) {
          setLiveRemuxFor(streamKey);
          return;
        }
        // A prepared stream that reports a fatal network error has lost its
        // session - the idle reaper removed it, or FFmpeg died. Retrying in place
        // keeps failing, so start a fresh preparation at the current position.
        const preparedAt = offsetRef.current + video.currentTime;
        if (isVod && remuxRef.current && preparedAt > 20 && remuxRestarts < 2) {
          remuxRestarts++;
          desiredOffset.current = { key: streamKey, at: preparedAt };
          setLoading(true);
          setSeekNonce((n) => n + 1);
          return;
        }
        // Retry a few times (a segment may still be written by FFmpeg), then give up
        // with a visible error instead of spinning forever.
        if (data.type === Hls.ErrorTypes.NETWORK_ERROR && networkRetries++ < 4) {
          // Resume at the current position. Without an explicit position hls.js
          // jumps back to its live sync point, which looks like a rewind.
          hls.startLoad(video.currentTime > 1 ? video.currentTime : -1);
          return;
        }
        // Prepared VOD that fails to decode: try a re-encode once before anything else.
        if (isVod && remuxRef.current && !forceTranscode && data.type === Hls.ErrorTypes.MEDIA_ERROR) {
          setForceTranscode(true);
          setLoading(true);
          setSeekNonce((n) => n + 1);
          return;
        }
        if (data.type === Hls.ErrorTypes.MEDIA_ERROR && mediaRetries++ < 3 && !(isVod && remuxRef.current)) {
          hls.recoverMediaError();
          return;
        }
        setErrorMsg(String(data.details || data.type || "fatal playback error"));
        onFatal();
      });
    };

    const attachNative = (src: string) => {
      video.src = src;
      video.load();
    };

    const startPlayback = async () => {
      if (wantRemux) {
        try {
          // The audio track is picked by the backend during the probe it needs
          // anyway. Asking /api/streams first meant a second full ffprobe before
          // anything started - measured 6.7 s on a real film.
          const autoAudio = !autoAudioRef.current;
          const res = await api.remux(
            current.kind,
            current.id,
            current.ext,
            autoAudio ? undefined : remuxAudio,
            liveRemux,
            seekAt > 1 ? seekAt : undefined,
            autoAudio ? appLang : undefined,
            forceTranscode || undefined
          );
          autoAudioRef.current = true;
          if (cancelled) {
            api.remuxStop(res.token);
            return;
          }
          sessionToken = res.token;
          remuxTokenRef.current = res.token;
          // Ab welcher Film-Sekunde dieser Stream läuft (0 = von vorne).
          offsetRef.current = res.offset ?? 0;
          const audio = res.audio ?? [];
          if (audio.length) {
            setAudioTracks(
              audio.map((a, i) => ({
                name: a.title || a.codec || `Audio ${i + 1}`,
                lang: a.lang ?? undefined,
              }))
            );
          }
          setAudioIndex(res.audio_index ?? 0);
          if (res.duration && res.duration > 0) setDuration(res.duration);

          // Text-Untertitel separat nach WebVTT holen (W4, Variante A). Bewusst
          // ohne await: die Wiedergabe startet sofort, die Untertitel kommen nach.
          const textSubs = res.subtitle.filter(
            (s) => s.codec && s.index != null && TEXT_SUB_CODECS.test(s.codec)
          );
          if (textSubs.length) {
            api
              .subs(
                res.token,
                textSubs.map((s) => s.index as number)
              )
              .then((subs) => {
                if (cancelled) return;
                // Deutsch und Englisch zuerst, in der Reihenfolge der
                // Oberflächensprache - der Rest bleibt erreichbar.
                const pref = appLang === "de" ? ["de", "en"] : ["en", "de"];
                const rank = (lang?: string) => {
                  const l = (lang || "").slice(0, 2).toLowerCase();
                  const at = pref.indexOf(l);
                  return at === -1 ? pref.length : at;
                };
                setSubTrax(
                  subs.tracks
                    .map((track, i) => {
                      const info = textSubs[i];
                      return {
                        url: track.url,
                        label: info?.title || langName(info?.lang ?? undefined) || `Untertitel ${i + 1}`,
                        lang: info?.lang ?? undefined,
                      };
                    })
                    .sort((a, b) => rank(a.lang) - rank(b.lang))
                );
              })
              .catch(() => undefined); // ohne Untertitel weiterspielen
          }

          playlistRef.current = API_BASE + res.playlist;
          setupHls(API_BASE + res.playlist, () => setError(true), true);
          return;
        } catch (err) {
          // FFmpeg unavailable or remux failed -> try direct playback, but keep the reason
          remuxErr = err instanceof Error ? err.message : String(err);
          // Wichtig: der Direktpfad muss die Länge aus dem Videoelement übernehmen,
          // sonst bleibt die Zeitleiste ohne Gesamtlänge (Füllung/Griff/Vorschau tot).
          remuxRef.current = false;
        }
      }
      const useHls = current.kind === "live" || ext.includes("m3u8") || ext === "";
      if (useHls && Hls.isSupported()) {
        setupHls(directUrl, () => {
          if (isVod && !forceRemux) setForceRemux(true);
          // A panel that only delivers raw MPEG-TS cannot be played by hls.js
          // directly - hand it to FFmpeg and play its rolling HLS playlist.
          else if (!isVod && !liveRemux) setLiveRemuxFor(streamKey);
          else setError(true);
        });
      } else {
        attachNative(directUrl);
      }
    };

    startPlayback();

    // A copied 10-bit stream can stay a black spinner on some machines. If nothing
    // has played after 14 s, retry once with a re-encode instead of hanging.
    let wd: number | null = null;
    if (wantRemux && !forceTranscode) {
      wd = window.setTimeout(() => {
        wd = null;
        if (cancelled) return;
        if (video.currentTime > 0.5) return;
        setForceTranscode(true);
        setLoading(true);
        setSeekNonce((n) => n + 1);
      }, 14000);
    }

    let endTimer: number | null = null;
    // Am Ende wird nicht mehr still weitergeschaltet: es kommt die Endkarte,
    // die den Wechsel anbietet (und je nach Einstellung automatisch startet).
    const onEnded = () => {
      setPlaying(false);
      if (endShownRef.current) return;
      // A remux whose upstream connection dropped ends *normally*: FFmpeg closes
      // the playlist with ENDLIST, hls.js reports "ended" - in the middle of the
      // film. Continue from that position with a fresh remux instead of showing
      // the end card.
      const at = offsetRef.current + video.currentTime;
      if (
        isVod &&
        remuxRef.current &&
        remuxRestarts < 2 &&
        durRef.current > 0 &&
        at < durRef.current - 10
      ) {
        remuxRestarts++;
        desiredOffset.current = { key: streamKey, at };
        endShownRef.current = false;
        setLoading(true);
        setSeekNonce((n) => n + 1);
        return;
      }
      showEndRef.current();
    };

    const onLoaded = () => {
      if (!remuxRef.current) {
        setDuration(Number.isFinite(video.duration) ? video.duration : 0);
      }
      video.playbackRate = speedRef.current;
      setLoading(false);
      if (!hlsRef.current) {
        const subs: TrackInfo[] = [];
        for (let i = 0; i < video.textTracks.length; i++) {
          const tt = video.textTracks[i];
          subs.push({ name: tt.label || tt.language || `Track ${i + 1}`, lang: tt.language });
        }
        if (subs.length) setSubtitleTracks(subs);
      }
      // Läuft der Stream schon an der gewünschten Stelle (Offset-Session), darf
      // nicht noch einmal gesprungen werden.
      if (offsetRef.current <= 0) {
        if (
          explicitStart !== undefined &&
          explicitStart > 0 &&
          current.kind !== "live" &&
          video.duration > 0
        ) {
          video.currentTime = Math.min(explicitStart, Math.max(0, video.duration - 5));
        } else if (
          explicitStart === undefined &&
          resume &&
          resume.position > 10 &&
          current.kind !== "live" &&
          video.duration > 0
        ) {
          video.currentTime = resume.position;
        }
      }
      // Quelle wirklich anspielen – auch die automatisch nachgeschobene Folge,
      // bei der kein Klick des Nutzers mehr kommt.
      requestPlay();
    };
    const onTime = () => {
      // Der Remux-Stream trägt seine eigene Zeitachse; die Filmzeit ergibt sich
      // aus Offset + Position im Stream.
      const abs = offsetRef.current + video.currentTime;
      setPosition(abs);
      const elDur = Number.isFinite(video.duration) ? video.duration : 0;
      // Gesamtlänge ist die des Films, nicht die des Rest-Stücks nach einem Sprung.
      const dur = durRef.current > 0 ? durRef.current : elDur;
      // Solange die Backend-Länge fehlt, die des Videoelements übernehmen.
      if (elDur > 0) setDuration((d) => (d > 0 ? d : elDur));
      const now = Date.now();
      if (now - lastSave.current > 4000) {
        lastSave.current = now;
        persist(abs, dur);
      }
      // Gepufferter Bereich (heller Balken hinter dem Fortschritt).
      let bufEnd = 0;
      try {
        const b = video.buffered;
        let end = 0;
        for (let i = 0; i < b.length; i++) {
          if (video.currentTime >= b.start(i) - 0.5 && video.currentTime <= b.end(i) + 5) {
            end = b.end(i);
            break;
          }
        }
        if (!end && b.length) end = b.end(b.length - 1);
        bufEnd = end;
        setBufferedPct(dur > 0 ? Math.min(100, ((offsetRef.current + end) / dur) * 100) : 0);
      } catch {
        /* buffered wirft, solange nichts geladen ist */
      }
      // Wächter: FFmpeg-Remux-Streams (HLS „event") melden am Ende nicht immer
      // ein „ended". Die Endkarte darf aber nur kommen, wenn wirklich nichts mehr
      // nachkommt: steht der Player nur hinter einer zu kurz geprobten Länge,
      // läuft die Folge weiter - dann wäre die Karte mitten in der Handlung.
      if (current.kind !== "live" && !endShownRef.current) {
        const atBufferEnd = bufEnd > 0 && video.currentTime >= bufEnd - 1;
        const plausibleEnd = durRef.current > 0 && abs >= durRef.current - 2;
        if (plausibleEnd && atBufferEnd && !video.paused) {
          if (endTimer === null) {
            endTimer = window.setTimeout(() => {
              endTimer = null;
              if (!cancelled) onEnded();
            }, 2500);
          }
        } else if (endTimer !== null) {
          window.clearTimeout(endTimer);
          endTimer = null;
        }
      }
    };
    const onErr = () => {
      // A direct attempt on an unsupported container -> switch to remux.
      if (isVod && !remuxRef.current && !forceRemux) {
        setForceRemux(true);
        return;
      }
      // Same for a live stream that only arrives as raw MPEG-TS (no hls.js).
      if (!isVod && !remuxRef.current && !liveRemux) {
        setLiveRemuxFor(streamKey);
        return;
      }
      const code = video.error?.code;
      setErrorMsg(
        remuxErr ??
          (code === 4 ? t("player.errUnsupported") : t("player.errCode", { code: code ?? "?" }))
      );
      setLoading(false);
      setError(true);
    };

    video.addEventListener("loadedmetadata", onLoaded);
    video.addEventListener("timeupdate", onTime);
    video.addEventListener("ended", onEnded);
    video.addEventListener("error", onErr);
    requestPlay();
    return () => {
      cancelled = true;
      if (endTimer !== null) window.clearTimeout(endTimer);
      if (playTimer !== null) window.clearTimeout(playTimer);
      video.removeEventListener("loadedmetadata", onLoaded);
      video.removeEventListener("timeupdate", onTime);
      video.removeEventListener("ended", onEnded);
      video.removeEventListener("error", onErr);
      if (wd !== null) window.clearTimeout(wd);
      cleanup();
      video.removeAttribute("src");
      video.load();
      playlistRef.current = null;
      if (sessionToken) api.remuxStop(sessionToken);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [streamKey, remuxAudio, forceRemux, forceTranscode, liveRemuxFor, seekNonce, reloadKey]);

  /**
   * Fehlt `current.next` (z.B. nach „Jetzt abspielen" oder nach einer
   * Zufallsfolge), wird die nächste Folge aus der Serie nachgeladen - sonst
   * bliebe der „Als Nächstes"-Streifen und die Automatik nach einer Folge stehen.
   */
  useEffect(() => {
    const c = current;
    setResolvedNext(null);
    if (!c || c.kind !== "series" || c.next || !seriesId) return;
    let cancelled = false;
    void (async () => {
      try {
        const d = await api.detail("series", seriesId as string);
        const all = (d.seasons ?? []).flatMap((s) =>
          (s.episodes ?? []).map((e) => ({ ...e, season: s.number }))
        );
        const i = all.findIndex((e) => e.id === c.id);
        const n = i >= 0 ? all[i + 1] : undefined;
        if (cancelled || !n) return;
        setResolvedNext({
          kind: "series",
          id: n.id,
          ext: n.extension,
          title: c.title,
          subtitle: `S${n.season} · E${n.num} – ${n.title}`,
        });
      } catch {
        /* ohne Antwort bleibt es beim Folgenende */
      }
    })();
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current?.id, current?.next, seriesId]);

  /**
   * Heruntergeladene Serien: die naechste Folge kommt aus den Downloads, damit sie
   * offline laeuft - und zwar die naechste, die tatsaechlich vorhanden ist.
   */
  useEffect(() => {
    const c = current;
    if (!c || c.kind !== "local" || c.next) return;
    let cancelled = false;
    void (async () => {
      try {
        const { items } = await api.downloads();
        const eps = items
          .filter(
            (i) =>
              i.kind === "series" &&
              i.state === "done" &&
              (!c.seriesId || i.series_id === c.seriesId)
          )
          .sort((a, b) => (a.season ?? 0) - (b.season ?? 0) || (a.episode ?? 0) - (b.episode ?? 0));
        if (cancelled) return;
        const i = eps.findIndex((e) => e.id === c.id);
        const n = i >= 0 ? eps[i + 1] : undefined;
        if (!n) return;
        setResolvedNext({
          kind: "local",
          id: n.id,
          ext: n.ext,
          title: n.title,
          subtitle: n.subtitle ?? undefined,
          seriesId: n.series_id ?? c.seriesId,
          sourceKind: "series",
          sourceId: n.source_id,
        });
      } catch {
        /* ohne Downloads bleibt es beim Folgenende */
      }
    })();
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current?.id, current?.kind, current?.seriesId]);

  /**
   * Fehlt die Serien-ID im Auftrag (ältere Verlaufseinträge, „Weiterschauen"),
   * wird die Serie über den exakten Titel im Katalog gesucht. Ohne sie gäbe es
   * weder „Als Nächstes" noch die Zufallsfolge - und die Endkarte behauptete
   * fälschlich das Serienende.
   */
  useEffect(() => {
    const c = current;
    setInferredSeriesId(null);
    if (!c || c.kind !== "series" || c.seriesId) return;
    let cancelled = false;
    void (async () => {
      try {
        const r = await api.browse({ kind: "series", q: c.title, sort: "name", page_size: 30 });
        const hit = r.items.find((i) => i.name === c.title);
        if (!cancelled && hit) setInferredSeriesId(hit.id);
      } catch {
        /* ohne Treffer bleibt es ohne Serien-ID */
      }
    })();
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current?.id, current?.title, current?.seriesId, current?.kind]);

  const persist = useCallback(
    (pos: number, dur: number) => {
      if (!current) return;
      saveHistory({
        key: current.historyKey,
        // A downloaded file belongs to the same history entry as its stream.
        kind: current.sourceKind ?? (current.kind as "movie" | "series" | "live"),
        id: current.sourceId ?? current.id,
        ext: current.ext,
        seriesId: seriesId ?? undefined,
        title: current.title,
        poster: current.poster,
        subtitle: current.subtitle,
        position: pos,
        duration: dur,
        updatedAt: Date.now(),
      });
    },
    [current, saveHistory]
  );

  const close = useCallback(() => {
    const v = videoRef.current;
    if (v) {
      const d = durRef.current > 0 ? durRef.current : Number.isFinite(v.duration) ? v.duration : 0;
      persist(offsetRef.current + v.currentTime, d);
    }
    cleanup();
    stop();
    // Eine Sprung-Anforderung gilt nur für diese Wiedergabe; beim nächsten
    // Start entscheidet wieder der Verlauf.
    desiredOffset.current = null;
  }, [persist, stop, cleanup]);

  /** „Jetzt abspielen" im Als-Nächstes-Band. */
  const goNextNow = useCallback(() => {
    const nx = nextEp;
    if (!nx || !current) return;
    const local = nx.kind === "local";
    play({
      kind: nx.kind,
      id: nx.id,
      ext: nx.ext,
      title: nx.title,
      subtitle: nx.subtitle,
      poster: current.poster,
      // Lokale Folgen teilen sich den Verlaufseintrag mit der gestreamten Fassung.
      historyKey: local ? `series:${nx.sourceId ?? nx.id}` : `${nx.kind}:${nx.id}`,
      sourceKind: local ? "series" : undefined,
      sourceId: local ? nx.sourceId : undefined,
      // Ohne die Serien-ID ginge im nächsten Player die Zufallsfolge und die
      // Automatik verloren.
      seriesId: nx.seriesId ?? current.seriesId,
    });
  }, [current, nextEp, seriesId, play]);

  const toggle = useCallback(() => {
    const v = videoRef.current;
    if (!v) return;
    if (v.paused) v.play().catch(() => {});
    else v.pause();
  }, []);

  /**
   * Verlässliche Gesamtlänge des Films. Nach einem Sprung startet die
   * Remux-Session mitten im Film - dann ist die Element-Dauer nur der Rest,
   * deshalb gewinnt die vom Backend geprobte Gesamtlänge.
   */
  const totalDuration = useCallback(() => {
    if (durRef.current > 0) return durRef.current;
    const v = videoRef.current;
    return v && Number.isFinite(v.duration) && v.duration > 0 ? v.duration : 0;
  }, []);

  /** Endkarte schließen und den Automatik-Countdown stoppen. */
  const cancelEnd = useCallback(() => {
    if (endTickRef.current !== null) {
      window.clearInterval(endTickRef.current);
      endTickRef.current = null;
    }
    endInRef.current = 0;
    setEndIn(0);
    setEndMode(null);
  }, []);

  /**
   * Endkarte: statt der nächsten Folge eine zufällige andere Folge derselben
   * Serie starten. Die Folgenliste wird frisch geholt, damit die Auswahl alle
   * Staffeln umfasst und nicht nur die gerade gespielte.
   */
  const playRandom = useCallback(async () => {
    const c = current;
    if (!c || !seriesId || randomBusy) return;
    setRandomBusy(true);
    try {
      if (c.kind === "local") {
        const { items } = await api.downloads();
        const pool = items.filter(
          (i) =>
            i.kind === "series" &&
            i.state === "done" &&
            i.id !== c.id &&
            (!c.seriesId || i.series_id === c.seriesId)
        );
        if (!pool.length) return;
        const n = pool[Math.floor(Math.random() * pool.length)];
        cancelEnd();
        play({
          kind: "local",
          id: n.id,
          ext: n.ext,
          title: n.title,
          poster: n.poster ?? c.poster,
          subtitle: n.subtitle ?? undefined,
          historyKey: `series:${n.source_id}`,
          sourceKind: "series",
          sourceId: n.source_id,
          seriesId: n.series_id ?? c.seriesId,
        });
        return;
      }
      const d = await api.detail("series", seriesId);
      const all = (d.seasons ?? []).flatMap((s) =>
        (s.episodes ?? []).map((e) => ({ ...e, season: s.number }))
      );
      const pool = all.filter((e) => e.id !== c.id);
      if (!pool.length) return;
      const ep = pool[Math.floor(Math.random() * pool.length)];
      const i = all.findIndex((e) => e.id === ep.id);
      const next = i >= 0 ? all[i + 1] : undefined;
      cancelEnd();
      play({
        kind: "series",
        id: ep.id,
        ext: ep.extension,
        title: c.title,
        poster: ep.cover ?? c.poster,
        subtitle: `S${ep.season} · E${ep.num} – ${ep.title}`,
        historyKey: `series:${ep.id}`,
        seriesId,
        next: next
          ? {
              kind: "series",
              id: next.id,
              ext: next.extension,
              title: c.title,
              subtitle: `S${next.season} · E${next.num} – ${next.title}`,
            }
          : undefined,
      });
    } catch {
      /* ohne Antwort bleibt die Endkarte stehen */
    } finally {
      setRandomBusy(false);
    }
  }, [current, play, cancelEnd, randomBusy, seriesId]);

  /** Countdown am Ende: zählt runter und startet dann die nächste Folge. */
  const startCountdown = useCallback(() => {
    if (endTickRef.current !== null) window.clearInterval(endTickRef.current);
    endInRef.current = END_COUNTDOWN;
    setEndIn(END_COUNTDOWN);
    endTickRef.current = window.setInterval(() => {
      endInRef.current -= 1;
      setEndIn(endInRef.current);
      if (endInRef.current <= 0) {
        if (endTickRef.current !== null) {
          window.clearInterval(endTickRef.current);
          endTickRef.current = null;
        }
        goNextNow();
      }
    }, 1000);
  }, [goNextNow]);

  /** „Automatik stoppen": für diese Folge nicht mehr automatisch weiterschalten. */
  const stopAuto = useCallback(() => {
    if (endTickRef.current !== null) {
      window.clearInterval(endTickRef.current);
      endTickRef.current = null;
    }
    endInRef.current = 0;
    setEndIn(0);
    autoOffRef.current = true;
    setAutoOff(true);
  }, []);

  /** Am Folgenende: Endkarte öffnen (mit Countdown, wenn die Automatik aktiv ist). */
  const openEndCard = useCallback(() => {
    if (!current || current.kind === "live" || endShownRef.current) return;
    // Auch lokale Folgen bekommen die Endkarte ("Nochmal von vorne"), selbst wenn
    // keine naechste Folge heruntergeladen ist.
    if (!nextEp && current.kind !== "series" && current.kind !== "local") return;
    endShownRef.current = true;
    setEndMode(nextEp ? "next" : "done");
    if (nextEp && autoplayNext && !autoOffRef.current) {
      startCountdown();
    } else {
      endInRef.current = 0;
      setEndIn(0);
    }
  }, [current, nextEp, autoplayNext, startCountdown]);

  // Die Listener im Ladepfad leben länger als ein Render – sie rufen die
  // jeweils aktuelle Fassung über die Ref auf.
  useEffect(() => {
    showEndRef.current = openEndCard;
  }, [openEndCard]);

  // Beim Verlassen des Players laufen keine Timer weiter.
  useEffect(
    () => () => {
      if (endTickRef.current !== null) window.clearInterval(endTickRef.current);
      if (flashTimer.current) window.clearTimeout(flashTimer.current);
      if (hideTimer.current) window.clearTimeout(hideTimer.current);
    },
    []
  );

  /** „Erneut abspielen" (Ende der Serie). */
  const restart = useCallback(() => {
    cancelEnd();
    endShownRef.current = false;
    const v = videoRef.current;
    if (!v) return;
    try {
      v.currentTime = 0;
    } catch {
      /* ignore */
    }
    v.play().catch(() => {});
  }, [cancelEnd]);

  /**
   * Sprung an eine absolute Filmzeit. Liegt das Ziel im bereits aufbereiteten
   * Bereich, wird lokal gesprungen; sonst startet der Remux an der Zielstelle
   * neu - nur so ist jede Position erreichbar, statt am Ende des aufbereiteten
   * Teils zu landen.
   */
  const seekToTime = useCallback(
    (t: number, keepHover = false, allowRestart = true) => {
      const v = videoRef.current;
      if (!v) return;
      const dur = totalDuration();
      if (!(dur > 0)) return;
      const target = Math.min(Math.max(0, t), Math.max(0, dur - 0.5));
      const off = offsetRef.current;
      let ready = 0;
      try {
        const r = v.seekable;
        if (r && r.length > 0) ready = r.end(r.length - 1);
      } catch {
        /* seekable wirft, solange nichts geladen ist */
      }
      const local = target - off;
      if (local >= 0 && local <= ready + 0.25) {
        try {
          v.currentTime = Math.max(0, local);
        } catch {
          /* ignore */
        }
        setPosition(target);
      } else if (allowRestart) {
        desiredOffset.current = { key: streamKey, at: target };
        setPosition(target);
        setLoading(true);
        setSeekNonce((n) => n + 1);
      }
      // Beim Ziehen (allowRestart = false) bleibt das Bild stehen, wenn das Ziel
      // noch nicht bereit ist; neu gestartet wird erst beim Loslassen.
      if (!keepHover) setHoverPct(null);
      endShownRef.current = false;
      cancelEnd();
    },
    [cancelEnd, streamKey, totalDuration]
  );

  /** Kurzer Einblender („+10 s") beim Springen. */
  const showFlash = useCallback((text: string) => {
    setFlash(text);
    if (flashTimer.current) window.clearTimeout(flashTimer.current);
    flashTimer.current = window.setTimeout(() => setFlash(null), 700);
  }, []);

  const seek = useCallback(
    (delta: number, withFlash = true) => {
      const v = videoRef.current;
      if (!v) return;
      const dur = totalDuration();
      if (!(dur > 0)) return;
      if (withFlash) showFlash(`${delta > 0 ? "+" : "−"}${Math.abs(delta)} s`);
      seekToTime(offsetRef.current + v.currentTime + delta);
    },
    [showFlash, seekToTime, totalDuration]
  );

  // Zeitleiste: Zeigerposition → Anteil.
  const barPctFromEvent = (e: React.PointerEvent<HTMLDivElement>) => {
    const el = e.currentTarget.getBoundingClientRect();
    if (!el.width) return 0;
    return Math.min(1, Math.max(0, (e.clientX - el.left) / el.width));
  };
  const onBarDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (current?.kind === "live") return;
    e.currentTarget.setPointerCapture(e.pointerId);
    draggingRef.current = true;
    setDragging(true);
    setHoverPct(barPctFromEvent(e));
    lastDragSeek.current = 0;
  };
  /**
   * Ziehen spult mit: das Bild folgt dem Zeiger, statt erst beim Loslassen zu
   * springen. Gedrosselt (siehe DRAG_SEEK_MS), damit der Remux hinterherkommt.
   */
  const onBarMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const f = barPctFromEvent(e);
    setHoverPct(f);
    if (!draggingRef.current) return;
    const dur = totalDuration();
    if (!(dur > 0)) return;
    const now = performance.now();
    if (now - lastDragSeek.current < DRAG_SEEK_MS) return;
    lastDragSeek.current = now;
    // Während des Ziehens nicht neu starten - sonst würde jeder Zwischenschritt
    // einen FFmpeg-Lauf auslösen. Der Neustart passiert beim Loslassen.
    seekToTime(f * dur, true, false);
  };
  const onBarUp = (e: React.PointerEvent<HTMLDivElement>) => {
    const wasDragging = draggingRef.current;
    const f = barPctFromEvent(e);
    draggingRef.current = false;
    setDragging(false);
    setHoverPct(null);
    if (!wasDragging) return;
    const dur = totalDuration();
    if (dur > 0) seekToTime(f * dur);
  };

  const toggleFullscreen = useCallback(() => {
    const el = wrapRef.current;
    if (!el) return;
    if (document.fullscreenElement) document.exitFullscreen();
    else el.requestFullscreen().catch(() => {});
  }, []);

  const selectAudio = (i: number) => {
    if (remuxRef.current) {
      setRemuxAudio(i);
      setAudioIndex(i);
    } else if (hlsRef.current) {
      hlsRef.current.audioTrack = i;
      setAudioIndex(i);
    }
  };
  const selectSubtitle = (i: number) => {
    const v = videoRef.current;
    // Indizes ab NATIVE_SUB_BASE gehören zu den extrahierten <track>-Elementen.
    const native = i >= NATIVE_SUB_BASE ? i - NATIVE_SUB_BASE : -1;
    if (hlsRef.current) hlsRef.current.subtitleTrack = native === -1 ? i : -1;
    v?.querySelectorAll("track").forEach((el, k) => {
      const tt = (el as HTMLTrackElement).track;
      if (tt) tt.mode = k === native ? "showing" : "disabled";
    });
    setSubtitleIndex(i);
  };
  const selectLevel = (i: number) => {
    if (hlsRef.current) {
      hlsRef.current.currentLevel = i;
      setLevelIndex(i);
    }
  };

  // keyboard
  useEffect(() => {
    if (!current) return;
    const live = current.kind === "live";
    const onKey = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA") return;
      switch (e.key) {
        case " ":
          e.preventDefault();
          toggle();
          break;
        case "ArrowRight":
          if (live) return;
          e.preventDefault();
          seek(e.shiftKey ? 30 : 10);
          break;
        case "ArrowLeft":
          if (live) return;
          e.preventDefault();
          seek(e.shiftKey ? -30 : -10);
          break;
        case "ArrowUp":
          e.preventDefault();
          setVolume((v) => Math.min(1, v + 0.1));
          break;
        case "ArrowDown":
          e.preventDefault();
          setVolume((v) => Math.max(0, v - 0.1));
          break;
        case "j":
        case "J":
          if (!live) seek(-10);
          break;
        case "l":
        case "L":
          if (!live) seek(10);
          break;
        case "f":
        case "F":
          toggleFullscreen();
          break;
        case "m":
        case "M":
          setMuted((m) => !m);
          break;
        case "?":
          setHelpOpen((o) => !o);
          break;
        case "Home":
          if (!live) seekToTime(0);
          break;
        case "End":
          if (!live) seekToTime(totalDuration() - 2);
          break;
        case "Escape":
          if (helpOpen) setHelpOpen(false);
          else if (tracksOpen) setTracksOpen(false);
          else if (endMode !== null) cancelEnd();
          else if (!document.fullscreenElement) close();
          break;
        default:
          if (!live && /^[0-9]$/.test(e.key)) seekToTime(totalDuration() * (Number(e.key) / 10));
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [
    current,
    toggle,
    seek,
    toggleFullscreen,
    close,
    tracksOpen,
    helpOpen,
    endMode,
    cancelEnd,
    seekToTime,
    totalDuration,
  ]);

  useEffect(() => {
    const v = videoRef.current;
    if (v) {
      v.volume = volume;
      v.muted = muted;
    }
  }, [volume, muted]);

  useEffect(() => {
    const onFs = () => setFullscreen(!!document.fullscreenElement);
    document.addEventListener("fullscreenchange", onFs);
    return () => document.removeEventListener("fullscreenchange", onFs);
  }, []);

  const revealControls = () => {
    setShowControls(true);
    if (hideTimer.current) window.clearTimeout(hideTimer.current);
    hideTimer.current = window.setTimeout(() => {
      const busy = draggingRef.current || endMode !== null || helpOpen || tracksOpen;
      if (!videoRef.current?.paused && !busy) setShowControls(false);
    }, 3000);
  };

  if (!current) return null;

  const isLive = current.kind === "live";
  const totalSecs = duration > 0 ? duration : durRef.current;
  const pct = totalSecs > 0 ? (position / totalSecs) * 100 : 0;
  const hasTracks =
    audioTracks.length > 1 || subtitleTracks.length > 0 || subTrax.length > 0 || levels.length > 1;
  // Zeitleiste: beim Ziehen/Hovern zeigt sie die Vorschau-Position.
  const previewSecs = hoverPct !== null ? hoverPct * totalSecs : null;
  const barPct = previewSecs !== null && totalSecs > 0 ? (previewSecs / totalSecs) * 100 : pct;
  const gripOn = hoverPct !== null || dragging;
  // Im letzten Stück einer Folge wird die nächste angeteasert.
  const upNext =
    !isLive &&
    !autoOff &&
    !error &&
    !endMode &&
    duration > 0 &&
    position >= duration - 20 &&
    nextEp
      ? nextEp
      : null;

  return (
    <div
      ref={wrapRef}
      className="fixed inset-0 z-50 flex flex-col bg-black"
      onMouseMove={revealControls}
    >
      <video
        ref={videoRef}
        className={`h-full w-full bg-black ${
          videoAspect === "zoom" ? "object-cover" : videoAspect === "fill" ? "object-fill" : "object-contain"
        }`}
        style={scaleX !== 1 ? { transform: `scaleX(${scaleX})` } : undefined}
        onDoubleClick={(e) => {
          if (current.kind === "live") return;
          const r = e.currentTarget.getBoundingClientRect();
          const left = (e.clientX - r.left) / Math.max(1, r.width) < 0.5;
          seek(left ? -10 : 10);
        }}
        onPlay={() => {
          setPlaying(true);
          cancelEnd();
        }}
        onPause={() => setPlaying(false)}
        onWaiting={() => setLoading(true)}
        onPlaying={() => {
          setLoading(false);
          setPlaying(true);
        }}
        playsInline
      >
        {subTrax.map((s, i) => (
          <track
            key={s.url}
            kind="subtitles"
            src={API_BASE + s.url}
            label={s.label}
            srcLang={s.lang || "und"}
            default={false}
            data-native-sub={NATIVE_SUB_BASE + i}
          />
        ))}
      </video>

      {loading && !error && (
        <div className="pointer-events-none absolute inset-0 flex items-center justify-center">
          <Loader2 className="animate-spin text-white/80" size={54} />
        </div>
      )}

      {error && (
        <div className="absolute inset-0 flex flex-col items-center justify-center gap-3 bg-black/80 px-8 text-center">
          <p className="max-w-md text-sm text-white/80">{t("player.streamError")}</p>
          {errorMsg && <p className="max-w-md break-words text-xs text-white/50">{errorMsg}</p>}
          {linuxCodecsMissing() && (
            <p className="max-w-lg rounded-xl border border-amber-400/40 bg-amber-400/10 px-3 py-2 text-xs leading-relaxed text-amber-200">
              {t("player.linuxCodecs")}
            </p>
          )}
          <div className="flex gap-2">
            <button
              className="btn btn-ghost"
              onClick={() => {
                setError(false);
                setErrorMsg(null);
                setLoading(true);
                setForceRemux(false);
                setReloadKey((k) => k + 1);
              }}
            >
              {t("common.retry")}
            </button>
            <button className="btn btn-ghost" onClick={close}>
              {t("common.close")}
            </button>
          </div>
        </div>
      )}

      {/* top bar */}
      <div
        className={`absolute inset-x-0 top-0 flex items-center gap-3 bg-gradient-to-b from-black/85 to-transparent p-5 transition-opacity duration-300 ${
          showControls ? "opacity-100" : "opacity-0"
        }`}
      >
        <button
          onClick={close}
          aria-label={t("common.back")}
          className="flex h-10 w-10 items-center justify-center rounded-full bg-white/10 text-white backdrop-blur transition hover:bg-white/20"
        >
          <ChevronLeft />
        </button>
        <div className="min-w-0">
          <div className="truncate text-base font-bold text-white">{current.title}</div>
          {current.subtitle && (
            <div className="truncate text-xs text-white/60">{current.subtitle}</div>
          )}
        </div>
        {isLive && (
          <span className="ml-2 inline-flex items-center gap-1.5 rounded-full bg-red-600 px-2.5 py-1 text-[11px] font-bold uppercase tracking-wide text-white">
            <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-white" /> {t("player.live")}
          </span>
        )}
        <button
          onClick={close}
          aria-label={t("common.close")}
          className="ml-auto flex h-10 w-10 items-center justify-center rounded-full bg-white/10 text-white backdrop-blur transition hover:bg-white/20"
        >
          <X />
        </button>
      </div>

      {/* center play */}
      <button
        onClick={toggle}
        className={`absolute left-1/2 top-1/2 flex h-20 w-20 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full bg-white/15 text-white backdrop-blur transition-opacity duration-300 hover:bg-white/25 ${
          showControls && !playing ? "opacity-100" : "pointer-events-none opacity-0"
        }`}
      >
        <Play size={34} fill="currentColor" />
      </button>

      {/* Einblender beim Springen (+10 s / −10 s) */}
      {flash && (
        <div
          className={`pointer-events-none absolute top-1/2 -translate-x-1/2 -translate-y-1/2 ${
            flash.startsWith("+") ? "left-[72%]" : "left-[28%]"
          }`}
        >
          <div className="rounded-2xl bg-black/60 px-5 py-3 text-lg font-bold tabular-nums text-white backdrop-blur">
            {flash}
          </div>
        </div>
      )}

      {/* track panel */}
      {tracksOpen && (
        <div className="absolute bottom-24 right-4 z-10 max-h-[60vh] w-72 overflow-y-auto rounded-2xl border border-white/10 bg-[#14161f]/95 p-3 text-sm shadow-2xl backdrop-blur">
          <div className="mb-2 text-xs font-bold uppercase tracking-widest text-white/50">
            {t("player.tracks")}
          </div>

          {audioTracks.length > 0 && (
            <TrackGroup title={t("player.audio")}>
              {audioTracks.map((a, i) => (
                <TrackRow key={i} active={i === audioIndex} onClick={() => selectAudio(i)}>
                  {a.name}
                  {langName(a.lang) ? ` (${langName(a.lang)})` : ""}
                </TrackRow>
              ))}
            </TrackGroup>
          )}

          {(subtitleTracks.length > 0 || subTrax.length > 0) && (
            <TrackGroup title={t("player.subtitles")}>
              <TrackRow active={subtitleIndex === -1} onClick={() => selectSubtitle(-1)}>
                {t("player.subtitleOff")}
              </TrackRow>
              {subtitleTracks.map((s, i) => (
                <TrackRow key={i} active={i === subtitleIndex} onClick={() => selectSubtitle(i)}>
                  {s.name}
                  {langName(s.lang) ? ` (${langName(s.lang)})` : ""}
                </TrackRow>
              ))}
              {subTrax.map((s, i) => (
                <TrackRow
                  key={s.url}
                  active={NATIVE_SUB_BASE + i === subtitleIndex}
                  onClick={() => selectSubtitle(NATIVE_SUB_BASE + i)}
                >
                  {/* Label enthält die Sprache bereits (z.B. "Deutsch"). */}
                  {s.label}
                </TrackRow>
              ))}
            </TrackGroup>
          )}

          {levels.length > 1 && (
            <TrackGroup title={t("player.quality")}>
              <TrackRow active={levelIndex === -1} onClick={() => selectLevel(-1)}>
                {t("player.auto")}
              </TrackRow>
              {levels.map((l, i) => (
                <TrackRow key={i} active={i === levelIndex} onClick={() => selectLevel(i)}>
                  {l.height ? `${l.height}p` : `${Math.round((l.bitrate ?? 0) / 1000)} kbps`}
                </TrackRow>
              ))}
            </TrackGroup>
          )}

          <TrackGroup title={t("player.aspect")}>
            <div className="flex flex-wrap gap-1 px-1">
              {ASPECTS.map((a) => (
                <button
                  key={a.key}
                  onClick={() => setVideoAspect(a.key)}
                  className={`rounded-lg px-2 py-1 text-xs font-semibold transition ${
                    videoAspect === a.key
                      ? "bg-[var(--accent)]/30 text-white"
                      : "bg-white/5 text-white/75 hover:bg-white/15"
                  }`}
                >
                  {a.label}
                </button>
              ))}
            </div>
          </TrackGroup>

          {!isLive && (
            <TrackGroup title={t("player.speed")}>
              <div className="flex flex-wrap gap-1 px-1">
                {[0.5, 0.75, 1, 1.25, 1.5, 2].map((r) => (
                  <button
                    key={r}
                    onClick={() => setSpeed(r)}
                    className={`rounded-lg px-2 py-1 text-xs font-semibold tabular-nums transition ${
                      speed === r
                        ? "bg-[var(--accent)]/30 text-white"
                        : "bg-white/5 text-white/75 hover:bg-white/15"
                    }`}
                  >
                    {r.toLocaleString(appLang === "de" ? "de-DE" : "en-US")}×
                  </button>
                ))}
              </div>
            </TrackGroup>
          )}

          {!hasTracks && isLive && <div className="px-1 py-2 text-white/60">—</div>}
        </div>
      )}

      {/* „Als Nächstes": läuft eine Folge aus, wird die folgende angeteasert. */}
      {upNext && !endMode && !tracksOpen && !helpOpen && (
        <div className="absolute inset-x-0 bottom-32 z-10 flex justify-center px-5">
          <div className="flex items-center gap-3 rounded-2xl border border-white/15 bg-black/75 px-4 py-3 backdrop-blur">
            <div className="min-w-0">
              <div className="text-[11px] font-bold uppercase tracking-widest text-white/50">
                {t("player.next")}
              </div>
              <div className="max-w-[52vw] truncate text-sm font-semibold text-white">
                {upNext.subtitle || upNext.title}
              </div>
            </div>
            <button className="btn btn-primary px-3 py-1.5 text-xs" onClick={goNextNow}>
              <Play size={14} fill="currentColor" /> {t("player.playNext")}
            </button>
            {(current.kind === "series" || current.kind === "local") && seriesId && (
              <button
                className="btn btn-ghost px-3 py-1.5 text-xs"
                onClick={() => void playRandom()}
                disabled={randomBusy}
              >
                <Shuffle size={14} /> {t("player.randomNext")}
              </button>
            )}
            <button
              className="shrink-0 rounded-full px-2 py-1 text-xs text-white/60 transition hover:text-white"
              onClick={() => {
                autoOffRef.current = true;
                setAutoOff(true);
              }}
            >
              {t("player.skipNext")}
            </button>
          </div>
        </div>
      )}

      {/* Endkarte: am Ende einer Folge die nächste anbieten */}
      {endMode && (
        <div
          className="absolute inset-0 z-20 flex items-end justify-center bg-black/55 px-4 pb-32 backdrop-blur-sm sm:items-center sm:pb-0"
          onClick={cancelEnd}
        >
          <div
            className="w-full max-w-xl overflow-hidden rounded-3xl border border-white/10 bg-[#14161f]/95 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex gap-4 p-5">
              <div className="relative hidden h-24 w-40 shrink-0 overflow-hidden rounded-xl bg-black sm:block">
                {current.poster && (
                  <img src={current.poster} alt="" className="h-full w-full object-cover opacity-70" />
                )}
                <div className="absolute inset-0 flex items-center justify-center">
                  <Play size={26} fill="currentColor" className="text-white/90" />
                </div>
              </div>
              <div className="min-w-0 flex-1">
                <div className="text-[11px] font-bold uppercase tracking-widest text-white/50">
                  {endMode === "next" ? t("player.epsEnd") : t("player.seriesEnd")}
                </div>
                <div className="mt-1 text-base font-bold leading-snug text-white">
                  {endMode === "next"
                    ? nextEp?.subtitle || nextEp?.title
                    : current.title}
                </div>
                <div className="mt-0.5 truncate text-xs text-white/55">
                  {endMode === "next" ? current.title : t("player.seriesEndHint")}
                </div>
                {endMode === "next" && endIn > 0 && (
                  <div className="mt-3">
                    <div className="mb-1.5 text-xs font-semibold text-[var(--accent-2)]">
                      {t("player.autoIn", { s: endIn })}
                    </div>
                    <div className="h-1 w-full overflow-hidden rounded-full bg-white/15">
                      <div
                        className="h-full rounded-full bg-[var(--accent-2)] transition-[width] duration-1000 ease-linear"
                        style={{ width: `${(endIn / END_COUNTDOWN) * 100}%` }}
                      />
                    </div>
                  </div>
                )}
              </div>
              <button
                onClick={cancelEnd}
                aria-label={t("common.close")}
                className="h-8 w-8 shrink-0 rounded-full text-white/60 transition hover:bg-white/10 hover:text-white"
              >
                <X size={18} className="mx-auto" />
              </button>
            </div>
            <div className="flex flex-wrap items-center gap-2 border-t border-white/10 bg-white/[0.03] px-5 py-3.5">
              {endMode === "next" ? (
                <>
                  <button
                    className="btn btn-primary px-4 py-2 text-sm"
                    onClick={() => {
                      cancelEnd();
                      goNextNow();
                    }}
                  >
                    <Play size={16} fill="currentColor" /> {t("player.playNext")}
                  </button>
                  {endIn > 0 && (
                    <button className="btn btn-ghost px-3 py-2 text-sm" onClick={stopAuto}>
                      {t("player.stopAuto")}
                    </button>
                  )}
                </>
              ) : (
                <button className="btn btn-primary px-4 py-2 text-sm" onClick={restart}>
                  <RotateCcw size={16} /> {t("player.replay")}
                </button>
              )}
              {(current.kind === "series" || current.kind === "local") && seriesId && (
                <button
                  className="btn btn-ghost px-3 py-2 text-sm"
                  onClick={() => void playRandom()}
                  disabled={randomBusy}
                >
                  <Shuffle size={16} /> {t("player.randomNext")}
                </button>
              )}
              <button className="btn btn-ghost ml-auto px-3 py-2 text-sm" onClick={cancelEnd}>
                {t("common.close")}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Tastenkürzel-Übersicht */}
      {helpOpen && (
        <div
          className="absolute inset-0 z-30 flex items-center justify-center bg-black/70 px-5 backdrop-blur-sm"
          onClick={() => setHelpOpen(false)}
        >
          <div
            className="w-full max-w-md rounded-3xl border border-white/10 bg-[#14161f]/95 p-5 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="mb-3 flex items-center justify-between">
              <div className="text-xs font-bold uppercase tracking-widest text-white/60">
                {t("player.shortcuts")}
              </div>
              <button
                onClick={() => setHelpOpen(false)}
                aria-label={t("common.close")}
                className="h-8 w-8 rounded-full text-white/60 transition hover:bg-white/10 hover:text-white"
              >
                <X size={18} className="mx-auto" />
              </button>
            </div>
            <div className="flex flex-col gap-1.5">
              {SHORTCUTS.map(([keys, label]) => (
                <div key={keys} className="flex items-center justify-between gap-4 text-sm">
                  <span
                    dir="ltr"
                    className="rounded-md border border-white/15 bg-white/5 px-2 py-0.5 font-mono text-[11px] text-white/85"
                  >
                    {keys}
                  </span>
                  <span className="text-white/70">{t(label)}</span>
                </div>
              ))}
            </div>
          </div>
        </div>
      )}

      {/* bottom controls */}
      <div
        className={`absolute inset-x-0 bottom-0 bg-gradient-to-t from-black/90 via-black/50 to-transparent px-5 pb-5 pt-16 transition-opacity duration-300 ${
          showControls ? "opacity-100" : "opacity-0"
        }`}
      >
        {!isLive && (
          <div className="mb-3 flex items-center gap-3">
            <span className="w-14 text-right text-xs tabular-nums text-white/70">
              {fmtTimeClock(previewSecs !== null && dragging ? previewSecs : position)}
            </span>

            {/* Zeitleiste: klick- und ziehbar, mit Vorschau-Zeit und Pufferspur. */}
            <div
              role="slider"
              tabIndex={0}
              aria-label={t("player.seek")}
              aria-valuemin={0}
              aria-valuemax={Math.round(totalSecs)}
              aria-valuenow={Math.round(position)}
              className="group relative flex flex-1 touch-none cursor-pointer items-center rounded-full py-3 outline-none focus-visible:ring-2 focus-visible:ring-white/60"
              onPointerDown={onBarDown}
              onPointerMove={onBarMove}
              onPointerUp={onBarUp}
              onPointerCancel={onBarUp}
              onPointerLeave={() => {
                if (!draggingRef.current) setHoverPct(null);
              }}
              onKeyDown={(e) => {
                if (e.key === "ArrowRight") seek(e.shiftKey ? 30 : 10);
                else if (e.key === "ArrowLeft") seek(e.shiftKey ? -30 : -10);
              }}
            >
              <div className="relative h-1.5 w-full rounded-full bg-white/20 transition-all duration-150 group-hover:h-2.5">
                {/* Puffer */}
                <div
                  className="absolute inset-y-0 left-0 rounded-full bg-white/25"
                  style={{ width: `${Math.min(100, bufferedPct)}%` }}
                />
                {/* Gesehen */}
                <div
                  className="absolute inset-y-0 left-0 rounded-full"
                  style={{
                    width: `${barPct}%`,
                    background: "linear-gradient(90deg, var(--accent), var(--accent-2))",
                  }}
                />
                {/* Griff */}
                <div
                  className={`absolute top-1/2 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-white bg-[var(--accent-2)] shadow-lg transition-all duration-150 ${
                    gripOn ? "h-3.5 w-3.5 opacity-100" : "h-1.5 w-1.5 opacity-0"
                  }`}
                  style={{ left: `${barPct}%` }}
                />
              </div>

              {/* Vorschau-Zeit über dem Zeiger */}
              {previewSecs !== null && totalSecs > 0 && (
                <div
                  className="pointer-events-none absolute -top-2 -translate-x-1/2 rounded-lg bg-black/85 px-2 py-0.5 text-[11px] font-semibold tabular-nums text-white shadow-lg"
                  style={{ left: `${barPct}%` }}
                >
                  {fmtTimeClock(previewSecs)}
                </div>
              )}
            </div>

            <span className="w-14 text-xs tabular-nums text-white/70">{fmtTimeClock(totalSecs)}</span>
          </div>
        )}

        <div className="flex items-center gap-4">
          <button onClick={toggle} className="text-white transition hover:text-[var(--accent-2)]">
            {playing ? <Pause size={26} /> : <Play size={26} fill="currentColor" />}
          </button>
          {!isLive && (
            <>
              <button
                onClick={() => seek(-10)}
                className="text-white/80 transition hover:text-white"
                title="-10s"
              >
                <SkipBack size={22} />
              </button>
              <button
                onClick={() => seek(10)}
                className="text-white/80 transition hover:text-white"
                title="+10s"
              >
                <SkipForward size={22} />
              </button>
            </>
          )}

          <div className="group flex items-center gap-2">
            <button onClick={() => setMuted((m) => !m)} className="text-white/80 hover:text-white">
              {muted || volume === 0 ? <VolumeX size={22} /> : <Volume2 size={22} />}
            </button>
            <input
              type="range"
              min={0}
              max={1}
              step={0.01}
              value={muted ? 0 : volume}
              onChange={(e) => {
                setVolume(Number(e.target.value));
                setMuted(false);
              }}
              className="h-1.5 w-24 cursor-pointer appearance-none rounded-full bg-white/20 accent-white"
            />
          </div>

          <div className="ml-auto flex items-center gap-3">
            <button
              onClick={() => setHelpOpen((o) => !o)}
              className={`transition ${
                helpOpen ? "text-[var(--accent-2)]" : "text-white/80 hover:text-white"
              }`}
              title={t("player.shortcuts")}
              aria-label={t("player.shortcuts")}
            >
              <Keyboard size={22} />
            </button>
            <button
              onClick={() => setTracksOpen((o) => !o)}
              className={`transition ${
                tracksOpen ? "text-[var(--accent-2)]" : "text-white/80 hover:text-white"
              }`}
              title={t("player.tracks")}
            >
              <Settings2 size={22} />
            </button>
            <span className="hidden text-[11px] font-medium text-white/50 sm:block">
              {isLive ? fmtTime(new Date().getTime() / 1000) : ""}
            </span>
            <button onClick={toggleFullscreen} className="text-white/80 hover:text-white">
              {fullscreen ? <Minimize size={22} /> : <Maximize size={22} />}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

function TrackGroup({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <div className="mb-3">
      <div className="mb-1 px-1 text-[11px] font-semibold uppercase tracking-wide text-white/40">
        {title}
      </div>
      <div className="flex flex-col">{children}</div>
    </div>
  );
}

function TrackRow({
  active,
  onClick,
  children,
}: {
  active: boolean;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <button
      onClick={onClick}
      className={`flex items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left transition ${
        active ? "bg-[var(--accent)]/25 text-white" : "text-white/85 hover:bg-white/10"
      }`}
    >
      <span className="truncate">{children}</span>
      {active && <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--accent-2)]" />}
    </button>
  );
}

