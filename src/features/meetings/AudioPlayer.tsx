import React, { useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { CircleAlert, Pause, Play, RotateCcw, RotateCw } from "lucide-react";
import { IconButton } from "@/components/ui/Button";
import { formatClock } from "./logic";

const icon16 = { size: 16, strokeWidth: 1.5, "aria-hidden": true } as const;
const SKIP_S = 10;
const RATES = [1, 1.25, 1.5, 2] as const;
const rateLabel = new Intl.NumberFormat("fr-FR", { maximumFractionDigits: 2 });

/** Barre de lecture : partie lue en accent, le reste en line-strong, curseur avec sa bordure accent-line. */
const RANGE = [
  "h-[20px] min-w-[160px] flex-1 cursor-pointer appearance-none bg-transparent",
  "[&::-webkit-slider-runnable-track]:h-[6px] [&::-webkit-slider-runnable-track]:rounded-full",
  "[&::-webkit-slider-runnable-track]:bg-[linear-gradient(to_right,var(--ubd-accent)_var(--played),var(--ubd-line-strong)_var(--played))]",
  "[&::-webkit-slider-thumb]:mt-[-5px] [&::-webkit-slider-thumb]:h-[16px] [&::-webkit-slider-thumb]:w-[16px] [&::-webkit-slider-thumb]:appearance-none",
  "[&::-webkit-slider-thumb]:rounded-full [&::-webkit-slider-thumb]:border [&::-webkit-slider-thumb]:border-accent-line [&::-webkit-slider-thumb]:bg-accent",
].join(" ");

/**
 * Le FLAC de la réunion : lecture, saut de 10 s, une barre de lecture et la vitesse. L'élément
 * <audio> appartient au parent, pour que la transcription puisse aussi s'y positionner.
 */
export const AudioPlayer: React.FC<{
  src: string;
  audio: React.RefObject<HTMLAudioElement>;
  /** La durée connue avant le chargement du fichier, d'après la réunion. */
  fallbackDurationMs: number;
  onTime: (ms: number) => void;
}> = ({ src, audio, fallbackDurationMs, onTime }) => {
  const { t } = useTranslation();
  const rateId = useId();
  const [playing, setPlaying] = useState(false);
  const [current, setCurrent] = useState(0);
  const [duration, setDuration] = useState(fallbackDurationMs / 1000);
  const [rate, setRate] = useState<number>(1);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (audio.current) audio.current.playbackRate = rate;
  }, [audio, rate]);

  const el = () => audio.current;
  const toggle = () => {
    const a = el();
    if (!a) return;
    if (a.paused) void a.play().catch(() => setFailed(true));
    else a.pause();
  };
  const seek = (seconds: number) => {
    const a = el();
    if (!a) return;
    a.currentTime = Math.max(0, Math.min(duration || seconds, seconds));
  };

  const played = duration > 0 ? Math.min(100, (current / duration) * 100) : 0;

  return (
    <section className="ubd-card flex flex-col gap-u4 px-u7 py-u5" aria-label={t("meetings.player.label")}>
      <audio
        ref={audio}
        src={src}
        preload="metadata"
        onPlay={() => setPlaying(true)}
        onPause={() => setPlaying(false)}
        onEnded={() => setPlaying(false)}
        onLoadedMetadata={(e) => {
          const d = e.currentTarget.duration;
          if (Number.isFinite(d) && d > 0) setDuration(d);
          setFailed(false);
        }}
        onTimeUpdate={(e) => {
          const time = e.currentTarget.currentTime;
          setCurrent(time);
          onTime(time * 1000);
        }}
        onError={() => setFailed(true)}
      />
      {failed ? (
        <p className="flex items-center gap-u3 text-danger-ink" role="alert">
          <CircleAlert {...icon16} />
          {t("meetings.player.failed")}
        </p>
      ) : (
        <div className="flex flex-wrap items-center gap-u4">
          <button
            type="button"
            onClick={toggle}
            aria-label={playing ? t("meetings.player.pause") : t("meetings.player.play")}
            title={playing ? t("meetings.player.pause") : t("meetings.player.play")}
            className="ubd-button ubd-button--primary h-[44px] w-[44px] shrink-0 justify-center p-0"
          >
            {playing ? <Pause {...icon16} /> : <Play {...icon16} />}
          </button>
          <IconButton label={t("meetings.player.back", { count: SKIP_S })} onClick={() => seek(current - SKIP_S)}>
            <RotateCcw {...icon16} />
          </IconButton>
          <IconButton label={t("meetings.player.forward", { count: SKIP_S })} onClick={() => seek(current + SKIP_S)}>
            <RotateCw {...icon16} />
          </IconButton>
          <input
            type="range"
            min={0}
            max={Math.max(1, Math.round(duration))}
            step={1}
            value={Math.min(Math.round(current), Math.max(1, Math.round(duration)))}
            onChange={(e) => seek(Number(e.target.value))}
            aria-label={t("meetings.player.position")}
            aria-valuetext={t("meetings.player.positionText", {
              current: formatClock(current * 1000),
              total: formatClock(duration * 1000),
            })}
            style={{ "--played": `${played}%` } as React.CSSProperties}
            className={RANGE}
          />
          <span className="shrink-0 text-[12px] tabular-nums text-muted" aria-hidden="true">
            {formatClock(current * 1000)} / {formatClock(duration * 1000)}
          </span>
          <label htmlFor={rateId} className="sr-only">
            {t("meetings.player.rate")}
          </label>
          <select
            id={rateId}
            className="ubd-field w-auto shrink-0"
            value={rate}
            onChange={(e) => setRate(Number(e.target.value))}
          >
            {RATES.map((r) => (
              <option key={r} value={r}>
                {t("meetings.player.rateValue", { value: rateLabel.format(r) })}
              </option>
            ))}
          </select>
        </div>
      )}
    </section>
  );
};
