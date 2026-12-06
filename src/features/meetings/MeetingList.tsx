import React from "react";
import { useTranslation } from "react-i18next";
import { ChevronRight, Download, Ellipsis, Pencil, Trash2, VolumeX } from "lucide-react";
import { Badge } from "@/components/ui/Card";
import { Menu } from "@/components/ui/Menu";
import { toDate } from "@/lib/api/invoke";
import type { MeetingInfo } from "@/lib/api/meetings";
import { formatDuration, summaryTone } from "./logic";
import type { MeetingActions } from "./useMeetingActions";

const icon16 = { size: 16, strokeWidth: 1.5, "aria-hidden": true } as const;

const dateThisYear = new Intl.DateTimeFormat("fr-FR", {
  weekday: "long",
  day: "numeric",
  month: "long",
  hour: "2-digit",
  minute: "2-digit",
});
const dateOtherYear = new Intl.DateTimeFormat("fr-FR", {
  day: "numeric",
  month: "long",
  year: "numeric",
  hour: "2-digit",
  minute: "2-digit",
});

/** "jeudi 4 décembre à 14:30", avec l'année quand ce n'est pas l'année en cours. */
export const meetingDate = (startedAt: number): string => {
  const date = toDate(startedAt);
  return (date.getFullYear() === new Date().getFullYear() ? dateThisYear : dateOtherYear).format(date);
};

const MeetingRow: React.FC<{ meeting: MeetingInfo; onOpen: (id: number) => void; actions: MeetingActions }> = ({
  meeting,
  onOpen,
  actions,
}) => {
  const { t } = useTranslation();
  const facts = (
    <>
      <span className="truncate font-semibold text-ink">{meeting.title}</span>
      <span className="text-muted">
        {meetingDate(meeting.startedAt)}
        {!meeting.active && ` · ${formatDuration(meeting.durationMs)}`}
      </span>
    </>
  );
  const badges = (
    <span className="flex shrink-0 flex-wrap items-center justify-end gap-u2">
      {meeting.active ? (
        <Badge tone="accent">{t("meetings.list.active")}</Badge>
      ) : (
        <>
          {!meeting.hasAudio && <Badge>{t("meetings.list.noAudio")}</Badge>}
          <Badge tone={summaryTone(meeting.summaryState)}>{t(`meetings.summary.state.${meeting.summaryState}`)}</Badge>
        </>
      )}
    </span>
  );

  return (
    <li className="ubd-card ubd-row flex items-center gap-u3 py-u2 pe-u4 ps-u2">
      {meeting.active ? (
        // La réunion en cours se suit dans le panneau du dessus, elle ne s'ouvre pas ici.
        <div className="flex min-w-0 flex-1 items-center gap-u4 px-u4 py-u3">
          <span className="flex min-w-0 flex-1 flex-col gap-[2px]">{facts}</span>
          {badges}
        </div>
      ) : (
        <button
          type="button"
          onClick={() => onOpen(meeting.id)}
          className="flex min-w-0 flex-1 cursor-pointer items-center gap-u4 rounded-control px-u4 py-u3 text-start hover:bg-paper-alt"
        >
          <span className="flex min-w-0 flex-1 flex-col gap-[2px]">{facts}</span>
          {badges}
          <ChevronRight {...icon16} className="shrink-0 text-muted" />
        </button>
      )}
      <Menu
        label={t("meetings.list.more", { title: meeting.title })}
        items={[
          { label: t("meetings.actions.rename"), icon: <Pencil {...icon16} />, onSelect: () => actions.rename(meeting) },
          {
            label: t("meetings.actions.export"),
            icon: <Download {...icon16} />,
            disabled: meeting.active,
            onSelect: () => void actions.exportMarkdown(meeting),
          },
          {
            label: t("meetings.actions.deleteAudio"),
            icon: <VolumeX {...icon16} />,
            disabled: meeting.active || !meeting.hasAudio,
            onSelect: () => actions.removeAudio(meeting),
          },
          {
            label: t("meetings.actions.delete"),
            icon: <Trash2 {...icon16} />,
            danger: true,
            disabled: meeting.active,
            onSelect: () => actions.remove(meeting),
          },
        ]}
        trigger={(props) => (
          <button
            type="button"
            {...props}
            aria-label={t("meetings.list.more", { title: meeting.title })}
            title={t("meetings.list.moreShort")}
            className="ubd-icon-button shrink-0"
          >
            <Ellipsis {...icon16} />
          </button>
        )}
      />
    </li>
  );
};

/** Les réunions passées, la plus récente en premier. */
export const MeetingList: React.FC<{
  meetings: MeetingInfo[];
  onOpen: (id: number) => void;
  actions: MeetingActions;
}> = ({ meetings, onOpen, actions }) => {
  const { t } = useTranslation();
  return (
    <section className="flex flex-col gap-u3" aria-labelledby="meetings-list-title">
      <h2 id="meetings-list-title" className="ubd-section-title">
        {t("meetings.list.title")}
      </h2>
      <ul className="flex flex-col gap-u3">
        {meetings.map((m) => (
          <MeetingRow key={m.id} meeting={m} onOpen={onOpen} actions={actions} />
        ))}
      </ul>
    </section>
  );
};
