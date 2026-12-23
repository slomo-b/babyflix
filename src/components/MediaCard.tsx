import { useState } from "react";
import { Download, Play } from "lucide-react";
import { imgUrl, MediaItem } from "../lib/api";
import { RatingBadge } from "./RatingBadge";
import { asRating, initials, initialsColor } from "../lib/format";
import { useT } from "../lib/i18n";
import { useStore } from "../lib/store";
import { SeriesDownloadDialog } from "./SeriesDownloadDialog";

function Placeholder({ name }: { name: string }) {
  return (
    <div
      className="flex h-full w-full items-center justify-center text-2xl font-black tracking-tight text-white/90"
      style={{ background: `linear-gradient(150deg, ${initialsColor(name)}, #12141d)` }}
    >
      {initials(name) || "?"}
    </div>
  );
}

export function MediaCard({
  item,
  width = 168,
  ratingOverride,
  onClick,
  badge,
  allowDownload = true,
}: {
  item: MediaItem;
  width?: number | string;
  ratingOverride?: number | null;
  onClick?: () => void;
  badge?: string;
  /** Serien-Karten zeigen einen Download-Knopf (Staffel-Auswahl). */
  allowDownload?: boolean;
}) {
  const t = useT();
  const [dlOpen, setDlOpen] = useState(false);
  const showDownload = allowDownload && item.kind === "series";
  const cover = imgUrl(item.cover);
  // `ratingOverride` kommt aus der IMDb-Anreicherung; der Panel-Wert ist bei
  // manchen Panels das Jahr und darf deshalb nicht als Stern erscheinen.
  const rating = ratingOverride ?? asRating(item.rating);
  const ratingSource = ratingOverride != null ? "imdb" : "panel";
  // Fortschritt zeigen, wenn der Titel schon angefangen wurde (Home-Karten).
  const entry = useStore((s) => s.history.find((h) => h.key === `${item.kind}:${item.id}`));
  const seenPct =
    entry && entry.duration > 0
      ? Math.min(100, Math.max(0, (entry.position / entry.duration) * 100))
      : 0;
  return (
    <div
      className="group card shrink-0"
      style={{ width }}
      onClick={onClick}
      role="button"
      tabIndex={0}
      onKeyDown={(e) => e.key === "Enter" && onClick?.()}
    >
      <div className="relative aspect-[2/3] w-full overflow-hidden bg-[var(--surface-2)]">
        {cover ? (
          <img
            src={cover}
            alt={item.name}
            loading="lazy"
            decoding="async"
            className="h-full w-full object-cover transition-transform duration-500 group-hover:scale-105"
          />
        ) : (
          <Placeholder name={item.name} />
        )}

        <div className="pointer-events-none absolute inset-0 bg-gradient-to-t from-black/90 via-black/5 to-transparent opacity-90" />

        {rating != null && (
          <div className="absolute left-2 top-2">
            <RatingBadge value={rating} source={ratingSource} />
          </div>
        )}
        {badge && (
          <div
            className={`absolute top-2 rounded-md bg-black/65 px-2 py-1 text-[10px] font-bold uppercase tracking-wide text-white/90 backdrop-blur ${
              showDownload ? "right-10" : "right-2"
            }`}
          >
            {badge}
          </div>
        )}

        {showDownload && (
          <button
            className="absolute right-2 top-2 z-10 flex h-7 w-7 items-center justify-center rounded-lg bg-black/65 text-white/90 backdrop-blur transition hover:bg-black/90 hover:text-white"
            title={t("detail.download")}
            onClick={(e) => {
              e.stopPropagation();
              setDlOpen(true);
            }}
          >
            <Download size={14} />
          </button>
        )}

        <div className="absolute inset-x-0 bottom-0 flex items-end justify-between gap-2 p-2.5">
          <div className="text-[13px] font-semibold leading-tight line-clamp-2 drop-shadow">
            {item.name}
          </div>
        </div>

        {seenPct > 1 && seenPct < 99 && (
          <>
            <div className="absolute inset-x-0 bottom-0 h-1.5 bg-black/55">
              <div
                className="h-full bg-gradient-to-r from-[var(--accent)] to-[var(--accent-2)]"
                style={{ width: `${seenPct}%` }}
              />
            </div>
            <div className="absolute right-2 bottom-2.5 rounded-md bg-black/70 px-1.5 py-0.5 text-[10px] font-semibold tabular-nums text-white/90 backdrop-blur">
              {Math.round(seenPct)}%
            </div>
          </>
        )}

        <div className="absolute inset-0 flex items-center justify-center opacity-0 transition-opacity duration-200 group-hover:opacity-100">
          <span className="flex h-12 w-12 items-center justify-center rounded-full bg-white/90 text-black shadow-lg">
            <Play size={20} fill="currentColor" />
          </span>
        </div>
      </div>

      {dlOpen && (
        <SeriesDownloadDialog
          seriesId={item.id}
          title={item.name}
          poster={item.cover ?? null}
          onClose={() => setDlOpen(false)}
        />
      )}
    </div>
  );
}

export function ChannelCard({
  item,
  width = 190,
  onClick,
}: {
  item: MediaItem;
  width?: number;
  onClick?: () => void;
}) {
  const t = useT();
  const logo = imgUrl(item.cover);
  return (
    <div
      className="card shrink-0 p-3"
      style={{ width }}
      onClick={onClick}
      role="button"
      tabIndex={0}
      onKeyDown={(e) => e.key === "Enter" && onClick?.()}
    >
      <div className="mb-2.5 flex h-16 items-center justify-center rounded-lg bg-[var(--surface-2)] p-2">
        {logo ? (
          <img src={logo} alt={item.name} loading="lazy" className="max-h-full max-w-full object-contain" />
        ) : (
          <span className="text-lg font-black text-white/70">{initials(item.name)}</span>
        )}
      </div>
      <div className="truncate text-[13px] font-semibold" title={item.name}>
        {item.name}
      </div>
      <div className="mt-0.5 flex items-center gap-2 text-[11px] text-[var(--muted)]">
        <span className="inline-flex items-center gap-1">
          <span className="h-1.5 w-1.5 rounded-full bg-[var(--ok)]" /> {t("common.live")}
        </span>
        {item.tv_archive && <span className="opacity-70">• {t("card.catchup")}</span>}
      </div>
    </div>
  );
}
