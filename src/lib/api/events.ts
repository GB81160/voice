import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { MeetingSegment, SummaryState } from "@/bindings";
import type { LiveMeeting } from "./meetings";
import { OVERLAY_PHASES, type OverlayPhase, type OverlayStatePayload } from "./types";

/** Les événements qu'écoutent les fenêtres (contrat §6). */
export const EVENTS = {
  micLevel: "mic-level",
  overlayState: "overlay-state",
  historyUpdated: "history-updated",
  statsUpdated: "stats-updated",
  /** Le menu de la zone de notification demande à la fenêtre principale d'afficher Notes ou les réglages. */
  navigate: "voice-navigate",
  /** Chaque seconde pendant une réunion, et une fois avec `active: null` à son arrêt. */
  meetingStatus: "meeting-status",
  /** Un bloc transcrit de la réunion en cours. */
  meetingSegment: "meeting-segment",
  /** Un flux silencieux, ou un périphérique perdu ou revenu. */
  meetingAlert: "meeting-alert",
  /** Un résumé commence ou se termine. */
  meetingSummary: "meeting-summary",
  /** La liste des réunions a changé. */
  meetingsUpdated: "meetings-updated",
} as const;

export const NAVIGATE_TARGETS = ["notes", "settings"] as const;
export type NavigateTarget = (typeof NAVIGATE_TARGETS)[number];

/** Lit une charge utile `voice-navigate` ; tout ce qui est inconnu est ignoré (null). */
export const parseNavigate = (payload: unknown): NavigateTarget | null =>
  typeof payload === "string" && (NAVIGATE_TARGETS as readonly string[]).includes(payload)
    ? (payload as NavigateTarget)
    : null;

const isPhase = (value: unknown): value is OverlayPhase =>
  typeof value === "string" && (OVERLAY_PHASES as readonly string[]).includes(value);

/**
 * Lit une charge utile `overlay-state` : `{ state, message, commandMode }`, ou une simple
 * chaîne de phase. Tout le reste est ignoré (null).
 */
export const parseOverlayState = (payload: unknown): OverlayStatePayload | null => {
  if (isPhase(payload)) return { state: payload, message: null, commandMode: false };
  if (payload && typeof payload === "object") {
    const record = payload as Record<string, unknown>;
    const state = record.state ?? record.phase;
    if (!isPhase(state)) return null;
    const message = typeof record.message === "string" ? record.message : null;
    return { state, message, commandMode: record.commandMode === true };
  }
  return null;
};

/**
 * Appelle `onChange` à chacun des événements donnés ; renvoie la fonction de nettoyage. Sert à
 * rafraîchir un écran quand le back signale que ses données ont changé.
 */
export const onEvents = (names: string[], onChange: () => void): (() => void) => {
  const pending: Promise<UnlistenFn>[] = names.map((name) => listen(name, () => onChange()));
  return () => {
    for (const p of pending) void p.then((off) => off()).catch(() => undefined);
  };
};

const record = (value: unknown): Record<string, unknown> | null =>
  value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null;

const finite = (value: unknown): number | null =>
  typeof value === "number" && Number.isFinite(value) ? value : null;

const level = (value: unknown): number => Math.max(0, Math.min(1, finite(value) ?? 0));

const parseActiveMeeting = (value: unknown): LiveMeeting | null => {
  const r = record(value);
  const id = finite(r?.id);
  if (!r || id === null) return null;
  return {
    id,
    elapsedMs: Math.max(0, finite(r.elapsedMs) ?? 0),
    micLevel: level(r.micLevel),
    systemLevel: level(r.systemLevel),
    micSilentMs: Math.max(0, finite(r.micSilentMs) ?? 0),
    systemSilentMs: Math.max(0, finite(r.systemSilentMs) ?? 0),
    pendingBlocks: Math.max(0, finite(r.pendingBlocks) ?? 0),
    // Absent (back plus ancien) : la source compte comme captée.
    micOk: r.micOk !== false,
    systemOk: r.systemOk !== false,
  };
};

/** Lit une charge utile `meeting-status` ; les niveaux restent dans 0..1. Illisible : null. */
export const parseMeetingStatus = (payload: unknown): { active: LiveMeeting | null } | null => {
  const r = record(payload);
  if (!r || !("active" in r)) return null;
  if (r.active === null) return { active: null };
  const active = parseActiveMeeting(r.active);
  return active ? { active } : null;
};

/** Lit un segment ; un segment sans id, sans heure ou sans texte en chaîne est ignoré. */
export const parseMeetingSegment = (value: unknown): MeetingSegment | null => {
  const r = record(value);
  const id = finite(r?.id);
  const startMs = finite(r?.startMs);
  if (!r || id === null || startMs === null || typeof r.text !== "string") return null;
  return { id, startMs, endMs: Math.max(startMs, finite(r.endMs) ?? startMs), text: r.text };
};

export interface MeetingSegmentEvent {
  meetingId: number;
  segment: MeetingSegment;
}

/** Lit une charge utile `meeting-segment` : `{ meetingId, segment }`. */
export const parseMeetingSegmentEvent = (payload: unknown): MeetingSegmentEvent | null => {
  const r = record(payload);
  const meetingId = finite(r?.meetingId);
  const segment = parseMeetingSegment(r?.segment);
  return meetingId === null || !segment ? null : { meetingId, segment };
};

export const MEETING_ALERT_KINDS = ["micSilent", "systemSilent", "deviceLost", "deviceBack", "transcriptionGap"] as const;
export type MeetingAlertKind = (typeof MEETING_ALERT_KINDS)[number];

export interface MeetingAlertEvent {
  meetingId: number;
  kind: MeetingAlertKind;
  /** La phrase propre au back (en français), affichée en détail. */
  message: string;
}

/** Lit une charge utile `meeting-alert` ; un type inconnu est ignoré (null). */
export const parseMeetingAlert = (payload: unknown): MeetingAlertEvent | null => {
  const r = record(payload);
  const meetingId = finite(r?.meetingId);
  const kind = r?.kind;
  if (meetingId === null || typeof kind !== "string" || !(MEETING_ALERT_KINDS as readonly string[]).includes(kind)) {
    return null;
  }
  return { meetingId, kind: kind as MeetingAlertKind, message: typeof r?.message === "string" ? r.message : "" };
};

const SUMMARY_STATE_VALUES: readonly SummaryState[] = ["none", "pending", "ready", "failed"];

export interface MeetingSummaryEvent {
  meetingId: number;
  state: SummaryState;
}

/** Lit une charge utile `meeting-summary` : `{ meetingId, state }`. */
export const parseMeetingSummary = (payload: unknown): MeetingSummaryEvent | null => {
  const r = record(payload);
  const meetingId = finite(r?.meetingId);
  const state = r?.state;
  if (meetingId === null || typeof state !== "string" || !(SUMMARY_STATE_VALUES as readonly string[]).includes(state)) {
    return null;
  }
  return { meetingId, state: state as SummaryState };
};
