import type { MeetingAlertEvent, MeetingAlertKind } from "@/lib/api/events";
import type { ActiveMeeting, MeetingDevice, MeetingInfo, MeetingSegment, SummaryState } from "@/lib/api/meetings";

const pad = (n: number) => String(n).padStart(2, "0");

/**
 * Une position dans la réunion, telle que l'affiche la transcription : "04:05", ou
 * "1:02:03" au-delà d'une heure. Les valeurs négatives ou illisibles valent 00:00.
 */
export const formatClock = (ms: number): string => {
  const total = Number.isFinite(ms) && ms > 0 ? Math.floor(ms / 1000) : 0;
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${pad(m)}:${pad(s)}`;
};

/** Largeur de la colonne des heures, pour que chaque phrase commence au même endroit. */
export const timeWidth = (segments: readonly MeetingSegment[]): string =>
  segments.some((s) => s.startMs >= 3_600_000) ? "w-[52px]" : "w-[38px]";

/** La durée d'une réunion en toutes lettres : "45 s", "12 min", "1 h 05 min", "2 h". */
export const formatDuration = (ms: number): string => {
  const total = Number.isFinite(ms) && ms > 0 ? Math.round(ms / 1000) : 0;
  if (total < 60) return `${total} s`;
  const minutes = Math.round(total / 60);
  if (minutes < 60) return `${minutes} min`;
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return m === 0 ? `${h} h` : `${h} h ${pad(m)} min`;
};

/** Les segments dans l'ordre chronologique ; un segment reçu deux fois n'est gardé qu'une fois (la dernière copie). */
export const mergeSegments = (
  segments: readonly MeetingSegment[],
  added: readonly MeetingSegment[],
): MeetingSegment[] => {
  const byId = new Map<number, MeetingSegment>();
  for (const s of segments) byId.set(s.id, s);
  for (const s of added) byId.set(s.id, s);
  return [...byId.values()].sort((a, b) => a.startMs - b.startMs || a.id - b.id);
};

/**
 * Le segment lu à `ms`, parmi des segments triés par début : le dernier
 * qui commence à `ms` ou avant, si `ms` est encore avant sa fin. Les segments
 * suivent les pauses et ne se chevauchent pas. Dans un silence entre deux : -1.
 */
export const findSegmentIndexAt = (segments: readonly MeetingSegment[], ms: number): number => {
  let lo = 0;
  let hi = segments.length - 1;
  let last = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (segments[mid].startMs <= ms) {
      last = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return last >= 0 && ms < segments[last].endMs ? last : -1;
};

/** Où commence la lecture pour un segment cliqué, en secondes pour `audio.currentTime`. */
export const seekSeconds = (segment: MeetingSegment): number => Math.max(0, segment.startMs) / 1000;

/** Le périphérique à présélectionner : celui par défaut de Windows, sinon le premier, sinon aucun (""). */
export const defaultDeviceId = (devices: readonly MeetingDevice[]): string =>
  (devices.find((d) => d.isDefault) ?? devices[0])?.id ?? "";

/**
 * Ce que reçoit `meetingStart` pour un choix : null garde le périphérique par défaut de Windows,
 * pour suivre encore Windows si ce périphérique par défaut change.
 */
export const deviceArg = (selectedId: string, devices: readonly MeetingDevice[]): string | null => {
  if (!selectedId) return null;
  const device = devices.find((d) => d.id === selectedId);
  return !device || device.isDefault ? null : device.id;
};

/** Un titre vide laisse le back dater la réunion. */
export const titleArg = (title: string): string | null => title.trim() || null;

/** Un nom de fichier que Windows accepte, tiré du titre de la réunion. */
export const exportFileName = (title: string, fallback: string): string => {
  const cleaned = title
    .replace(/[<>:"/\\|?*\u0000-\u001f]/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .replace(/[. ]+$/, "")
    .slice(0, 80)
    .trim();
  return `${cleaned || fallback}.md`;
};

/** Une alerte affichée pendant la réunion, jusqu'à ce qu'elle soit fermée ou que le problème disparaisse. */
export interface LiveAlert {
  kind: MeetingAlertKind;
  /** La phrase propre au back, affichée sous la nôtre. */
  message: string;
}

/**
 * Ajoute une alerte : une par type, la plus récente en haut. Un périphérique qui revient
 * remplace l'alerte "device lost", et inversement.
 */
export const applyAlert = (alerts: readonly LiveAlert[], event: MeetingAlertEvent): LiveAlert[] => {
  const opposite: Partial<Record<MeetingAlertKind, MeetingAlertKind>> = {
    deviceBack: "deviceLost",
    deviceLost: "deviceBack",
  };
  const rest = alerts.filter((a) => a.kind !== event.kind && a.kind !== opposite[event.kind]);
  return [{ kind: event.kind, message: event.message }, ...rest];
};

/** Sous ce seuil, un flux compte comme de nouveau entendu et son alerte "silent" disparaît. */
export const SILENCE_CLEARED_MS = 1000;

/**
 * Les alertes à garder quand une réunion s'affiche comme démarrée : celles déjà
 * reçues pour elle (une source qui n'a pas pu s'ouvrir prévient avant le retour
 * du démarrage), aucune d'une autre réunion.
 */
export const alertsForStart = (alerts: readonly LiveAlert[], alertsMeetingId: number | null, meetingId: number): LiveAlert[] =>
  alertsMeetingId === meetingId ? [...alerts] : [];

/** Retire les alertes "silent" d'un flux de nouveau entendu. */
export const resolveAlerts = (alerts: readonly LiveAlert[], status: ActiveMeeting): LiveAlert[] => {
  const next = alerts.filter(
    (a) =>
      !(a.kind === "micSilent" && status.micSilentMs < SILENCE_CLEARED_MS) &&
      !(a.kind === "systemSilent" && status.systemSilentMs < SILENCE_CLEARED_MS),
  );
  return next.length === alerts.length ? (alerts as LiveAlert[]) : next;
};

export type AlertTone = "warning" | "danger" | "success";

export const alertTone = (kind: MeetingAlertKind): AlertTone =>
  kind === "deviceLost" ? "danger" : kind === "deviceBack" ? "success" : "warning";

export type BadgeTone = "neutral" | "accent" | "success" | "danger";

export const summaryTone = (state: SummaryState): BadgeTone =>
  state === "ready" ? "success" : state === "failed" ? "danger" : state === "pending" ? "accent" : "neutral";

/** Met à jour l'état du résumé d'une réunion dans la liste, sans la recharger. */
export const withSummaryState = (
  meetings: readonly MeetingInfo[],
  meetingId: number,
  state: SummaryState,
): MeetingInfo[] => meetings.map((m) => (m.id === meetingId ? { ...m, summaryState: state } : m));
