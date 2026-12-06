import React, { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { CircleAlert, CircleCheck, Mic, Square, TriangleAlert, X } from "lucide-react";
import { Button, IconButton } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Card";
import { LevelMeter } from "@/features/settings/MicTest";
import { errorDetail } from "@/lib/api/invoke";
import {
  meetingDevices,
  meetingStart,
  meetingStop,
  type MeetingDevice,
  type MeetingDevices,
  type MeetingInfo,
} from "@/lib/api/meetings";
import { notify } from "@/stores/noticeStore";
import { useMeetingLive } from "./liveStore";
import { alertTone, defaultDeviceId, deviceArg, formatClock, formatDuration, timeWidth, titleArg, type LiveAlert } from "./logic";

const icon16 = { size: 16, strokeWidth: 1.5, "aria-hidden": true } as const;

/** Un flux silencieux depuis ce délai reçoit une indication sous son vumètre, avant l'alerte des 20 s. */
const QUIET_HINT_MS = 5000;

const DeviceSelect: React.FC<{
  label: string;
  devices: MeetingDevice[];
  value: string;
  onChange: (id: string) => void;
  disabled: boolean;
}> = ({ label, devices, value, onChange, disabled }) => {
  const { t } = useTranslation();
  const id = useId();
  return (
    <div className="flex min-w-0 flex-col gap-u2">
      <label htmlFor={id} className="font-medium text-ink">
        {label}
      </label>
      <select id={id} className="ubd-field" value={value} disabled={disabled} onChange={(e) => onChange(e.target.value)}>
        {devices.length === 0 && <option value="">{t("meetings.start.windowsDefault")}</option>}
        {devices.map((d) => (
          <option key={d.id} value={d.id}>
            {d.isDefault ? t("meetings.start.defaultDevice", { name: d.name }) : d.name}
          </option>
        ))}
      </select>
    </div>
  );
};

/** Choisir les périphériques et un titre, puis démarrer. */
const StartForm: React.FC<{ onStarted: (info: MeetingInfo) => void }> = ({ onStarted }) => {
  const { t } = useTranslation();
  const titleId = useId();
  const [devices, setDevices] = useState<MeetingDevices>({ inputs: [], outputs: [] });
  const [devicesFailed, setDevicesFailed] = useState(false);
  const [input, setInput] = useState("");
  const [output, setOutput] = useState("");
  const [title, setTitle] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let alive = true;
    meetingDevices()
      .then((found) => {
        if (!alive) return;
        setDevices(found);
        setInput(defaultDeviceId(found.inputs));
        setOutput(defaultDeviceId(found.outputs));
      })
      .catch((e: unknown) => {
        console.error("Failed to list the meeting devices:", e);
        if (alive) setDevicesFailed(true);
      });
    return () => {
      alive = false;
    };
  }, []);

  const start = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      const info = await meetingStart(deviceArg(input, devices.inputs), deviceArg(output, devices.outputs), titleArg(title));
      setTitle("");
      onStarted(info);
    } catch (err) {
      console.error("Failed to start a meeting:", err);
      notify({ title: t("meetings.errors.start"), detail: errorDetail(err) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <form className="ubd-card flex flex-col gap-u5 p-u7" onSubmit={start} aria-labelledby={`${titleId}-title`}>
      <div>
        <h2 id={`${titleId}-title`} className="ubd-card-title">
          {t("meetings.start.title")}
        </h2>
        <p className="mt-u1 text-muted">{t("meetings.start.lead")}</p>
      </div>
      {devicesFailed && (
        <Notice tone="warning" icon={<TriangleAlert {...icon16} />}>
          {t("meetings.start.devicesFailed")}
        </Notice>
      )}
      <div className="grid grid-cols-1 gap-u5 min-[900px]:grid-cols-2">
        <DeviceSelect label={t("meetings.start.input")} devices={devices.inputs} value={input} onChange={setInput} disabled={busy} />
        <DeviceSelect label={t("meetings.start.output")} devices={devices.outputs} value={output} onChange={setOutput} disabled={busy} />
        <div className="flex min-w-0 flex-col gap-u2 min-[900px]:col-span-2">
          <label htmlFor={titleId} className="font-medium text-ink">
            {t("meetings.start.name")}
          </label>
          <input
            id={titleId}
            type="text"
            className="ubd-field"
            value={title}
            maxLength={120}
            disabled={busy}
            placeholder={t("meetings.start.namePlaceholder")}
            aria-describedby={`${titleId}-hint`}
            onChange={(e) => setTitle(e.target.value)}
          />
        </div>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-u4 border-t border-line pt-u5">
        <p id={`${titleId}-hint`} className="max-w-[520px] text-muted">
          {t("meetings.start.hint")}
        </p>
        <Button variant="primary" type="submit" disabled={busy} icon={<Mic {...icon16} />}>
          {busy ? t("meetings.start.starting") : t("meetings.start.action")}
        </Button>
      </div>
    </form>
  );
};

const ALERT_ICON = { warning: TriangleAlert, danger: CircleAlert, success: CircleCheck } as const;

/** Ce qui s'est passé et quoi faire, jusqu'à fermeture ou résolution. */
const AlertNotice: React.FC<{ alert: LiveAlert; onDismiss: () => void }> = ({ alert, onDismiss }) => {
  const { t } = useTranslation();
  const tone = alertTone(alert.kind);
  const Icon = ALERT_ICON[tone];
  return (
    <div className={`ubd-notice ubd-notice--${tone}`}>
      <span className="mt-[1px] shrink-0">
        <Icon {...icon16} />
      </span>
      <div className="min-w-0 flex-1">
        <p className="font-semibold">{t(`meetings.alerts.${alert.kind}.title`)}</p>
        {/* La phrase du back nomme le périphérique (par exemple celui sur lequel la capture a repris). */}
        {alert.message.trim() && <p className="mt-[2px]">{alert.message}</p>}
        <p className="mt-[2px]">{t(`meetings.alerts.${alert.kind}.action`)}</p>
      </div>
      <IconButton label={t("meetings.alerts.dismiss")} onClick={onDismiss} className="-my-u1 -me-u2 shrink-0">
        <X {...icon16} />
      </IconButton>
    </div>
  );
};

/**
 * Le niveau d'une source. Pas captée du tout (`ok` à false) : un état clair en mots
 * et un vumètre vide, pas un simple vumètre à zéro.
 */
const StreamMeter: React.FC<{ label: string; level: number; silentMs: number; ok: boolean; downLabel: string }> = ({
  label,
  level,
  silentMs,
  ok,
  downLabel,
}) => {
  const { t } = useTranslation();
  const quiet = silentMs >= QUIET_HINT_MS;
  return (
    <div className="flex min-w-0 flex-col gap-u2">
      <div className="flex min-h-[20px] items-center justify-between gap-u3">
        <span className="font-medium text-ink">{label}</span>
        {ok ? (
          <span className="text-[12px] text-muted">
            {quiet ? t("meetings.live.silentFor", { duration: formatDuration(silentMs) }) : t("meetings.live.heard")}
          </span>
        ) : (
          <span className="flex items-center gap-[4px] text-[12px] font-semibold text-danger-ink">
            <CircleAlert size={14} strokeWidth={1.5} aria-hidden="true" />
            {downLabel}
          </span>
        )}
      </div>
      <LevelMeter level={ok ? level : 0} label={ok ? t("meetings.live.levelOf", { name: label }) : downLabel} />
    </div>
  );
};

/** La réunion en cours : chrono, niveaux, alertes et la transcription au fil de l'eau. */
const LivePanel: React.FC<{ title: string; onStopped: (info: MeetingInfo) => void }> = ({ title, onStopped }) => {
  const { t } = useTranslation();
  const status = useMeetingLive((s) => s.status);
  const segments = useMeetingLive((s) => s.segments);
  const alerts = useMeetingLive((s) => s.alerts);
  const dismissAlert = useMeetingLive((s) => s.dismissAlert);
  const stopped = useMeetingLive((s) => s.stopped);
  const [busy, setBusy] = useState(false);
  const log = useRef<HTMLOListElement>(null);
  const pinned = useRef(true);

  // La transcription suit les nouvelles phrases, sauf si tu es remonté pour lire.
  useLayoutEffect(() => {
    const el = log.current;
    if (el && pinned.current) el.scrollTop = el.scrollHeight;
  }, [segments.length]);

  if (!status) return null;

  const stop = async () => {
    setBusy(true);
    try {
      const info = await meetingStop();
      stopped();
      onStopped(info);
    } catch (err) {
      console.error("Failed to stop the meeting:", err);
      notify({ title: t("meetings.errors.stop"), detail: errorDetail(err) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="ubd-card flex flex-col overflow-hidden" aria-label={t("meetings.live.label")}>
      <div className="flex flex-wrap items-center gap-u5 bg-surface-dark px-u7 py-u5 text-paper">
        <span className="relative flex h-[12px] w-[12px] shrink-0" aria-hidden="true">
          <span className="absolute inset-0 animate-ping rounded-full bg-accent-on-dark opacity-60" />
          <span className="relative h-[12px] w-[12px] rounded-full bg-accent-on-dark" />
        </span>
        <div className="min-w-0 flex-1">
          <p className="ubd-eyebrow text-accent-on-dark">{t("meetings.live.recording")}</p>
          <p className="truncate text-[15px] font-semibold">{title}</p>
        </div>
        <p className="text-[28px] font-semibold tabular-nums tracking-[-0.5px]" role="timer" aria-label={t("meetings.live.elapsed")}>
          {formatClock(status.elapsedMs)}
        </p>
        <Button
          variant="primary"
          disabled={busy}
          onClick={() => void stop()}
          icon={<Square {...icon16} />}
          className="focus-visible:outline-accent-on-dark"
        >
          {busy ? t("meetings.live.stopping") : t("meetings.live.stop")}
        </Button>
      </div>

      <div className="flex flex-col gap-u5 p-u7">
        <div aria-live="assertive" className="flex flex-col gap-u3 empty:hidden">
          {alerts.map((a) => (
            <AlertNotice key={a.kind} alert={a} onDismiss={() => dismissAlert(a.kind)} />
          ))}
        </div>

        <div className="grid grid-cols-1 gap-u5 min-[900px]:grid-cols-[1fr_1fr_auto]">
          <StreamMeter
            label={t("meetings.live.mic")}
            level={status.micLevel}
            silentMs={status.micSilentMs}
            ok={status.micOk !== false}
            downLabel={t("meetings.live.micDown")}
          />
          <StreamMeter
            label={t("meetings.live.system")}
            level={status.systemLevel}
            silentMs={status.systemSilentMs}
            ok={status.systemOk !== false}
            downLabel={t("meetings.live.systemDown")}
          />
          <p className="self-end text-muted min-[900px]:text-end">
            {status.pendingBlocks > 0
              ? t("meetings.live.pending", { count: status.pendingBlocks })
              : t("meetings.live.upToDate")}
          </p>
        </div>

        <div className="flex flex-col gap-u2">
          <h3 className="font-semibold text-ink">{t("meetings.live.transcript")}</h3>
          {segments.length === 0 ? (
            <p className="rounded-control border border-line bg-paper-alt px-u4 py-u4 text-muted">{t("meetings.live.waiting")}</p>
          ) : (
            <ol
              ref={log}
              role="log"
              aria-label={t("meetings.live.transcript")}
              tabIndex={0}
              onScroll={(e) => {
                const el = e.currentTarget;
                pinned.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
              }}
              className="flex max-h-[300px] select-text flex-col gap-u2 overflow-y-auto rounded-control border border-line bg-paper-alt px-u4 py-u4"
            >
              {segments.map((s) => (
                <li key={s.id} className="flex gap-u4 leading-[1.55]">
                  <span className={`shrink-0 pt-[1px] text-[12px] tabular-nums text-muted ${timeWidth(segments)}`}>
                    {formatClock(s.startMs)}
                  </span>
                  <span className="text-ink">{s.text}</span>
                </li>
              ))}
            </ol>
          )}
        </div>
      </div>
    </section>
  );
};

/** Démarrer une réunion, ou suivre celle en cours d'enregistrement. */
export const RecorderPanel: React.FC<{
  activeTitle: string | null;
  onStarted: (info: MeetingInfo) => void;
  onStopped: (info: MeetingInfo) => void;
}> = ({ activeTitle, onStarted, onStopped }) => {
  const { t } = useTranslation();
  const running = useMeetingLive((s) => s.status !== null);
  return running ? (
    <LivePanel title={activeTitle ?? t("meetings.live.untitled")} onStopped={onStopped} />
  ) : (
    <StartForm onStarted={onStarted} />
  );
};
