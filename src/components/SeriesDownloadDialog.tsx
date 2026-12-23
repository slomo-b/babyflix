import { useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Download, Loader2, X } from "lucide-react";
import { api } from "../lib/api";
import { useT } from "../lib/i18n";

/**
 * Auswahl-Dialog: ganze Staffeln einer Serie herunterladen.
 *
 * Wird von jeder Serien-Karte (Start, Serien, Suche) und der Detailseite
 * geoeffnet. Bereits geladene oder wartende Folgen werden uebersprungen.
 */
export function SeriesDownloadDialog({
  seriesId,
  title,
  poster,
  initialSeason,
  onClose,
}: {
  seriesId: string;
  title: string;
  poster?: string | null;
  /** Vorauswahl: diese Staffel ist angehakt (z. B. die gerade geoeffnete). */
  initialSeason?: number;
  onClose: () => void;
}) {
  const t = useT();
  const qc = useQueryClient();
  const [picked, setPicked] = useState<Set<number> | null>(null);
  const [busy, setBusy] = useState(false);

  const detailQ = useQuery({
    queryKey: ["detail", "series", seriesId],
    queryFn: () => api.detail("series", seriesId),
    staleTime: 1000 * 60 * 30,
  });

  const downloadsQ = useQuery({
    queryKey: ["downloads"],
    queryFn: api.downloads,
    enabled: true,
  });

  const seasons = detailQ.data?.seasons ?? [];

  // Vorauswahl: gewuenschte Staffel, sonst die erste.
  useEffect(() => {
    if (picked !== null || seasons.length === 0) return;
    const first = initialSeason ?? seasons[0].number;
    setPicked(new Set(seasons.some((s) => s.number === first) ? [first] : [seasons[0].number]));
  }, [seasons, picked, initialSeason]);

  const have = useMemo(() => {
    const set = new Set<string>();
    for (const d of downloadsQ.data?.items ?? []) {
      if (d.kind === "series" && d.state !== "paused" && d.state !== "error") set.add(d.source_id);
    }
    return set;
  }, [downloadsQ.data]);

  const episodesOf = (nums: Set<number>) =>
    seasons
      .filter((s) => nums.has(s.number))
      .flatMap((s) => s.episodes.map((e) => ({ ...e, season: s.number })));

  const selected = picked ?? new Set<number>();
  const chosen = episodesOf(selected);
  const missing = chosen.filter((e) => !have.has(e.id));
  const allSelected = seasons.length > 0 && selected.size === seasons.length;

  const toggleSeason = (n: number) => {
    setPicked((prev) => {
      const next = new Set(prev ?? []);
      if (next.has(n)) next.delete(n);
      else next.add(n);
      return next;
    });
  };

  const toggleAll = () => {
    setPicked(allSelected ? new Set() : new Set(seasons.map((s) => s.number)));
  };

  const start = async () => {
    if (!missing.length) {
      onClose();
      return;
    }
    setBusy(true);
    try {
      // In Bloecken, damit nicht hunderte Anfragen gleichzeitig losgehen.
      for (let i = 0; i < missing.length; i += 8) {
        await Promise.all(
          missing.slice(i, i + 8).map((ep) =>
            api
              .download({
                kind: "series",
                id: ep.id,
                title,
                subtitle: `S${ep.season} · E${ep.num} – ${ep.title}`,
                poster: poster ?? undefined,
                series_id: seriesId,
                season: ep.season,
                episode: ep.num,
                ext: ep.extension,
              })
              .catch(() => undefined)
          )
        );
      }
      await qc.invalidateQueries({ queryKey: ["downloads"] });
    } finally {
      setBusy(false);
      onClose();
    }
  };

  return createPortal(
    <div
      className="fixed inset-0 z-[100] flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={onClose}
    >
      <div
        className="flex max-h-[85vh] w-full max-w-lg flex-col overflow-hidden rounded-2xl border border-[var(--border)] bg-[#12141d] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-start gap-3 border-b border-[var(--border)] p-4">
          <Download size={18} className="mt-0.5 shrink-0 text-[var(--accent-2)]" />
          <div className="min-w-0 flex-1">
            <div className="text-sm font-bold">{t("downloads.dialog.title")}</div>
            <div className="truncate text-xs text-[var(--muted)]">{title}</div>
          </div>
          <button
            className="shrink-0 rounded-lg p-1.5 text-[var(--muted)] transition hover:bg-white/10 hover:text-white"
            onClick={onClose}
          >
            <X size={16} />
          </button>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-3">
          {detailQ.isLoading && (
            <div className="flex items-center gap-2 p-4 text-sm text-[var(--muted)]">
              <Loader2 size={15} className="animate-spin" /> {t("downloads.dialog.loading")}
            </div>
          )}
          {detailQ.isError && (
            <div className="p-4 text-sm text-rose-300">{t("downloads.dialog.error")}</div>
          )}

          {seasons.length > 0 && (
            <>
              <button
                className="mb-2 flex w-full items-center gap-2 rounded-xl bg-white/[0.04] px-3 py-2 text-left text-sm font-semibold transition hover:bg-white/[0.08]"
                onClick={toggleAll}
              >
                <span
                  className={`flex h-4 w-4 items-center justify-center rounded border ${
                    allSelected
                      ? "border-[var(--accent)] bg-[var(--accent)] text-white"
                      : "border-white/30"
                  }`}
                >
                  {allSelected && <Check size={12} />}
                </span>
                {t("downloads.dialog.all")}
                <span className="ml-auto text-xs font-normal text-[var(--muted)]">
                  {seasons.reduce((n, s) => n + s.episodes.length, 0)} {t("downloads.dialog.episodesShort")}
                </span>
              </button>

              <div className="space-y-1">
                {seasons.map((s) => {
                  const on = selected.has(s.number);
                  const doneCount = s.episodes.filter((e) => have.has(e.id)).length;
                  const openCount = s.episodes.length - doneCount;
                  return (
                    <button
                      key={s.number}
                      className={`flex w-full items-center gap-3 rounded-xl px-3 py-2 text-left text-sm transition ${
                        on ? "bg-[var(--accent)]/15" : "hover:bg-white/[0.05]"
                      }`}
                      onClick={() => toggleSeason(s.number)}
                    >
                      <span
                        className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border ${
                          on ? "border-[var(--accent)] bg-[var(--accent)] text-white" : "border-white/30"
                        }`}
                      >
                        {on && <Check size={12} />}
                      </span>
                      <span className="min-w-0 flex-1 truncate">{s.name || t("downloads.season", { n: s.number })}</span>
                      <span className="shrink-0 text-xs text-[var(--muted)]">
                        {openCount === 0
                          ? t("downloads.dialog.complete")
                          : `${openCount} ${t("downloads.dialog.episodesShort")}`}
                      </span>
                      {doneCount > 0 && (
                        <span className="shrink-0 rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10px] font-semibold text-emerald-300">
                          {t("downloads.dialog.have", { n: doneCount })}
                        </span>
                      )}
                    </button>
                  );
                })}
              </div>
            </>
          )}
        </div>

        <div className="flex items-center justify-between gap-3 border-t border-[var(--border)] p-4">
          <span className="text-xs text-[var(--muted)]">
            {chosen.length > 0
              ? t("downloads.dialog.summary", { n: missing.length })
              : t("downloads.dialog.none")}
          </span>
          <div className="flex shrink-0 items-center gap-2">
            <button className="btn btn-ghost py-2" onClick={onClose} disabled={busy}>
              {t("downloads.cancel")}
            </button>
            <button
              className="btn btn-primary py-2"
              onClick={() => void start()}
              disabled={busy || missing.length === 0}
            >
              {busy ? <Loader2 size={15} className="animate-spin" /> : <Download size={15} />}
              {t("downloads.dialog.start")}
            </button>
          </div>
        </div>
      </div>
    </div>,
    document.body
  );
}
