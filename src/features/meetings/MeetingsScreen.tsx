import React, { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Users } from "lucide-react";
import { PageHeader } from "@/components/layout/PageHeader";
import { Button } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Card";
import { EmptyState } from "@/components/ui/EmptyState";
import type { MeetingInfo } from "@/lib/api/meetings";
import { useMeetingLive } from "./liveStore";
import { formatClock } from "./logic";
import { MeetingDetailView } from "./MeetingDetailView";
import { MeetingList } from "./MeetingList";
import { RecorderPanel } from "./RecorderPanel";
import { useMeetingActions } from "./useMeetingActions";
import { useMeetingList } from "./useMeetingList";

/** Enregistrer un appel vidéo, puis le relire : la liste des réunions, ou une réunion. */
export const MeetingsScreen: React.FC = () => {
  const { t } = useTranslation();
  const list = useMeetingList();
  const initialize = useMeetingLive((s) => s.initialize);
  const started = useMeetingLive((s) => s.started);
  const live = useMeetingLive((s) => s.status);
  const [openId, setOpenId] = useState<number | null>(null);
  const [version, setVersion] = useState(0);
  const heading = useRef<HTMLDivElement>(null);
  const returning = useRef(false);

  useEffect(() => initialize(), [initialize]);

  const changed = () => {
    list.reload();
    setVersion((v) => v + 1);
  };
  const actions = useMeetingActions({
    onRenamed: changed,
    onAudioDeleted: changed,
    onDeleted: (id) => {
      list.reload();
      setOpenId((current) => (current === id ? null : current));
    },
  });

  const backToList = () => {
    returning.current = true;
    setOpenId(null);
  };

  // De retour sur la liste, le focus va sur son titre.
  useEffect(() => {
    if (openId === null && returning.current) {
      returning.current = false;
      heading.current?.focus({ preventScroll: true });
    }
  }, [openId]);

  const activeTitle = live ? (list.meetings.find((m) => m.id === live.id)?.title ?? null) : null;

  if (openId !== null) {
    return (
      <div className="flex flex-col gap-u5">
        {live && (
          <Notice tone="warning">
            <div className="flex flex-wrap items-center justify-between gap-u3">
              <p>{t("meetings.detail.liveBanner", { time: formatClock(live.elapsedMs) })}</p>
              <Button small onClick={backToList}>
                {t("meetings.detail.liveShow")}
              </Button>
            </div>
          </Notice>
        )}
        <MeetingDetailView id={openId} onBack={backToList} actions={actions} version={version} />
        {actions.dialogs}
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-u7">
      <div ref={heading} tabIndex={-1} className="focus:outline-none">
        <PageHeader title={t("meetings.title")} lead={t("meetings.lead")} />
      </div>

      {list.problem === "missing" ? (
        <Notice tone="danger">
          <p className="font-semibold">{t("common.unavailableTitle")}</p>
          <p className="mt-[2px]">{t("common.unavailableBody")}</p>
        </Notice>
      ) : (
        <>
          <RecorderPanel
            activeTitle={activeTitle}
            onStarted={(info: MeetingInfo) => {
              started(info);
              list.reload();
            }}
            onStopped={(info: MeetingInfo) => {
              list.reload();
              setOpenId(info.id);
            }}
          />

          {list.problem === "failed" && (
            <Notice tone="danger">
              <p className="font-semibold">{t("meetings.errors.load")}</p>
              <p className="mt-[2px]">{t("common.retryHint")}</p>
              <Button small className="mt-u3" onClick={list.reload}>
                {t("common.retry")}
              </Button>
            </Notice>
          )}

          {list.loading ? (
            <p className="text-muted">{t("common.loading")}</p>
          ) : list.meetings.length === 0 ? (
            list.problem === null && (
              <EmptyState icon={<Users size={22} strokeWidth={1.5} aria-hidden="true" />} title={t("meetings.empty.title")}>
                {t("meetings.empty.body")}
              </EmptyState>
            )
          ) : (
            <MeetingList meetings={list.meetings} onOpen={setOpenId} actions={actions} />
          )}
        </>
      )}
      {actions.dialogs}
    </div>
  );
};
