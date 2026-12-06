import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import Markdown, { type Components } from "react-markdown";
import { convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ArrowLeft, Download, Ellipsis, LoaderCircle, Pencil, RefreshCw, ScrollText, Trash2, VolumeX } from "lucide-react";
import { PageHeader } from "@/components/layout/PageHeader";
import { Button } from "@/components/ui/Button";
import { Badge, Notice } from "@/components/ui/Card";
import { Menu } from "@/components/ui/Menu";
import { CopyButton } from "@/features/history/CopyButton";
import { EVENTS, onEvents, parseMeetingSummary } from "@/lib/api/events";
import { ApiError, errorDetail } from "@/lib/api/invoke";
import { meetingGet, meetingSummarize, type MeetingDetail, type MeetingSegment, type SummaryState } from "@/lib/api/meetings";
import { notify } from "@/stores/noticeStore";
import { AudioPlayer } from "./AudioPlayer";
import { meetingDate } from "./MeetingList";
import { findSegmentIndexAt, formatClock, formatDuration, seekSeconds, summaryTone, timeWidth } from "./logic";
import type { MeetingActions } from "./useMeetingActions";

const icon16 = { size: 16, strokeWidth: 1.5, "aria-hidden": true } as const;

/**
 * Le résumé vient du modèle local : liens et images s'affichent en texte
 * brut, pour que rien ne puisse y ouvrir une page ni charger un fichier distant.
 */
const SAFE_MARKDOWN: Components = {
  a: ({ children }) => <span className="underline decoration-accent-line underline-offset-2">{children}</span>,
  img: ({ alt }) => <span>{alt}</span>,
};

/** Les phrases avec leur heure ; celle en cours de lecture est surlignée, un clic lance la lecture à partir d'elle. */
const Transcript: React.FC<{
  segments: MeetingSegment[];
  activeIndex: number;
  canPlay: boolean;
  onPlayFrom: (segment: MeetingSegment) => void;
}> = ({ segments, activeIndex, canPlay, onPlayFrom }) => {
  const { t } = useTranslation();
  const list = useRef<HTMLOListElement>(null);

  // Garde visible la phrase en cours de lecture, dans la transcription seulement.
  useLayoutEffect(() => {
    const box = list.current;
    const item = activeIndex >= 0 ? box?.children[activeIndex] : null;
    if (!box || !(item instanceof HTMLElement)) return;
    // La liste est `relative` : offsetTop compte depuis son haut.
    const top = item.offsetTop;
    if (top < box.scrollTop || top + item.offsetHeight > box.scrollTop + box.clientHeight) {
      box.scrollTop = Math.max(0, top - box.clientHeight / 3);
    }
  }, [activeIndex]);

  if (segments.length === 0) {
    return <p className="px-u7 py-u6 text-muted">{t("meetings.detail.noTranscript")}</p>;
  }

  const width = timeWidth(segments);

  return (
    <ol ref={list} className="relative flex max-h-[560px] flex-col gap-[2px] overflow-y-auto px-u4 py-u4">
      {segments.map((s, i) => {
        const active = i === activeIndex;
        const body = (
          <>
            <span className={`shrink-0 pt-[1px] text-[12px] tabular-nums ${width} ${active ? "font-semibold text-ink" : "text-muted"}`}>
              {formatClock(s.startMs)}
            </span>
            <span className="text-ink">{s.text}</span>
          </>
        );
        return (
          <li key={s.id}>
            {canPlay ? (
              <button
                type="button"
                aria-current={active ? "true" : undefined}
                onClick={() => onPlayFrom(s)}
                className={`flex w-full cursor-pointer gap-u4 rounded-control px-u3 py-u2 text-start leading-[1.55] ${
                  active ? "bg-accent-soft shadow-[inset_3px_0_0_var(--ubd-accent-line)]" : "hover:bg-paper-alt"
                }`}
              >
                <span className="sr-only">{t("meetings.detail.playFrom")}</span>
                {body}
              </button>
            ) : (
              <p className="flex gap-u4 px-u3 py-u2 leading-[1.55]">{body}</p>
            )}
          </li>
        );
      })}
    </ol>
  );
};

const SummaryCard: React.FC<{
  state: SummaryState;
  summary: string | null;
  canSummarize: boolean;
  onSummarize: () => void;
}> = ({ state, summary, canSummarize, onSummarize }) => {
  const { t } = useTranslation();
  const pending = state === "pending";
  return (
    <section className="ubd-card flex min-w-0 flex-col" aria-labelledby="meeting-summary-title">
      <div className="flex flex-wrap items-center gap-u3 border-b border-line px-u7 py-u4">
        <h2 id="meeting-summary-title" className="ubd-card-title">
          {t("meetings.summary.title")}
        </h2>
        <Badge tone={summaryTone(state)}>{t(`meetings.summary.state.${state}`)}</Badge>
      </div>
      <div className="px-u7 py-u6" aria-live="polite">
        {pending ? (
          <p className="flex items-center gap-u3 text-muted">
            <LoaderCircle {...icon16} className="shrink-0 animate-spin" />
            {t("meetings.summary.pending")}
          </p>
        ) : state === "failed" ? (
          <Notice tone="danger">
            <p className="font-semibold">{t("meetings.summary.failedTitle")}</p>
            <p className="mt-[2px]">{t("meetings.summary.failedBody")}</p>
          </Notice>
        ) : summary?.trim() ? (
          <div className="ubd-prose select-text">
            <Markdown components={SAFE_MARKDOWN}>{summary}</Markdown>
          </div>
        ) : (
          <p className="text-muted">{canSummarize ? t("meetings.summary.none") : t("meetings.summary.nothingToSummarize")}</p>
        )}
      </div>
      <div className="flex flex-wrap items-center justify-end gap-u2 border-t border-line px-u7 py-u3">
        {state === "ready" && summary && <CopyButton text={summary} label={t("meetings.summary.copy")} withText />}
        <Button small disabled={pending || !canSummarize} onClick={onSummarize} icon={<RefreshCw {...icon16} />}>
          {state === "none" ? t("meetings.summary.make") : t("meetings.summary.redo")}
        </Button>
      </div>
    </section>
  );
};

/** Une réunion passée : audio, transcription synchronisée, résumé. */
export const MeetingDetailView: React.FC<{
  id: number;
  onBack: () => void;
  actions: MeetingActions;
  /** Incrémenté par l'écran après un renommage ou une suppression de l'audio, pour recharger. */
  version: number;
}> = ({ id, onBack, actions, version }) => {
  const { t } = useTranslation();
  const [detail, setDetail] = useState<MeetingDetail | null>(null);
  const [problem, setProblem] = useState<"missing" | "failed" | null>(null);
  const [summaryState, setSummaryState] = useState<SummaryState>("none");
  const [positionMs, setPositionMs] = useState(0);
  const audio = useRef<HTMLAudioElement>(null);
  const heading = useRef<HTMLDivElement>(null);

  const load = useCallback(() => {
    meetingGet(id)
      .then((d) => {
        setDetail(d);
        setSummaryState(d.meeting.summaryState);
        setProblem(null);
      })
      .catch((e: unknown) => {
        console.error("Failed to load a meeting:", e);
        setProblem(e instanceof ApiError && e.missing ? "missing" : "failed");
      });
  }, [id]);

  useEffect(load, [load, version]);
  useEffect(() => onEvents([EVENTS.meetingsUpdated], load), [load]);

  // Le résumé lancé en arrière-plan après l'arrêt, ou refait.
  useEffect(() => {
    const off = listen(EVENTS.meetingSummary, (event) => {
      const parsed = parseMeetingSummary(event.payload);
      if (!parsed || parsed.meetingId !== id) return;
      setSummaryState(parsed.state);
      if (parsed.state !== "pending") load();
    });
    return () => {
      void off.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, [id, load]);

  // Ouvrir une réunion place le focus sur son titre, pour le clavier et les lecteurs d'écran.
  const loaded = detail !== null;
  useEffect(() => {
    if (loaded) heading.current?.focus({ preventScroll: true });
  }, [loaded]);

  const summarize = async () => {
    setSummaryState("pending");
    try {
      const summary = await meetingSummarize(id);
      setDetail((d) => (d ? { ...d, summary, meeting: { ...d.meeting, summaryState: "ready" } } : d));
      setSummaryState("ready");
    } catch (err) {
      console.error("Failed to summarize a meeting:", err);
      setSummaryState("failed");
      notify({ title: t("meetings.errors.summarize"), detail: errorDetail(err) });
    }
  };

  const playFrom = (segment: MeetingSegment) => {
    const a = audio.current;
    if (!a) return;
    a.currentTime = seekSeconds(segment);
    setPositionMs(segment.startMs);
    void a.play().catch((e: unknown) => console.error("Failed to play the meeting audio:", e));
  };

  const back = (
    <Button variant="quiet" small icon={<ArrowLeft {...icon16} />} onClick={onBack} className="self-start">
      {t("meetings.detail.back")}
    </Button>
  );

  if (problem) {
    return (
      <div className="flex flex-col gap-u5">
        {back}
        <Notice tone="danger">
          <p className="font-semibold">{problem === "missing" ? t("common.unavailableTitle") : t("meetings.errors.loadOne")}</p>
          <p className="mt-[2px]">{problem === "missing" ? t("common.unavailableBody") : t("common.retryHint")}</p>
          <Button small className="mt-u3" onClick={load}>
            {t("common.retry")}
          </Button>
        </Notice>
      </div>
    );
  }

  if (!detail) return <p className="text-muted">{t("common.loading")}</p>;

  const { meeting, segments, summary } = detail;
  const src = meeting.hasAudio && meeting.audioPath ? convertFileSrc(meeting.audioPath) : null;
  const activeIndex = src ? findSegmentIndexAt(segments, positionMs) : -1;
  const info = { ...meeting, summaryState };

  return (
    <div className="flex flex-col gap-u5">
      {back}
      <div ref={heading} tabIndex={-1} className="focus:outline-none">
        <PageHeader
          title={meeting.title}
          lead={t("meetings.detail.lead", {
            date: meetingDate(meeting.startedAt),
            duration: formatDuration(meeting.durationMs),
            count: segments.length,
          })}
          actions={
            <>
              <Button icon={<Download {...icon16} />} onClick={() => void actions.exportMarkdown(info)}>
                {t("meetings.actions.export")}
              </Button>
              <Menu
                label={t("meetings.detail.more")}
                items={[
                  { label: t("meetings.actions.rename"), icon: <Pencil {...icon16} />, onSelect: () => actions.rename(info) },
                  {
                    label: t("meetings.actions.deleteAudio"),
                    icon: <VolumeX {...icon16} />,
                    disabled: !meeting.hasAudio,
                    onSelect: () => actions.removeAudio(info),
                  },
                  {
                    label: t("meetings.actions.delete"),
                    icon: <Trash2 {...icon16} />,
                    danger: true,
                    onSelect: () => actions.remove(info),
                  },
                ]}
                trigger={(props) => (
                  <button
                    type="button"
                    {...props}
                    aria-label={t("meetings.detail.more")}
                    title={t("meetings.detail.more")}
                    className="ubd-icon-button h-[38px] w-[38px]"
                  >
                    <Ellipsis {...icon16} />
                  </button>
                )}
              />
            </>
          }
        />
      </div>

      {src ? (
        <AudioPlayer key={src} src={src} audio={audio} fallbackDurationMs={meeting.durationMs} onTime={setPositionMs} />
      ) : (
        <Notice icon={<VolumeX {...icon16} />}>{t("meetings.detail.audioDeleted")}</Notice>
      )}

      <div className="grid grid-cols-1 items-start gap-u5 min-[1180px]:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
        <SummaryCard
          state={summaryState}
          summary={summary}
          canSummarize={segments.length > 0}
          onSummarize={() => void summarize()}
        />
        <section className="ubd-card flex min-w-0 flex-col" aria-labelledby="meeting-transcript-title">
          <div className="flex items-center justify-between gap-u3 border-b border-line px-u7 py-u4">
            <h2 id="meeting-transcript-title" className="ubd-card-title flex items-center gap-u3">
              <ScrollText {...icon16} />
              {t("meetings.detail.transcript")}
            </h2>
            {src && segments.length > 0 && <span className="text-[12px] text-muted">{t("meetings.detail.clickHint")}</span>}
          </div>
          <Transcript segments={segments} activeIndex={activeIndex} canPlay={src !== null} onPlayFrom={playFrom} />
        </section>
      </div>
    </div>
  );
};
