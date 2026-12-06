import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import {
  EVENTS,
  parseMeetingAlert,
  parseMeetingSegmentEvent,
  parseMeetingStatus,
} from "@/lib/api/events";
import { meetingGet, meetingStatus, type LiveMeeting, type MeetingInfo, type MeetingSegment } from "@/lib/api/meetings";
import { alertsForStart, applyAlert, mergeSegments, resolveAlerts, type LiveAlert } from "./logic";

interface LiveStore {
  /** La réunion en cours, d'après `meeting-status` ; null quand aucune ne tourne. */
  status: LiveMeeting | null;
  /**
   * La réunion à laquelle appartiennent les segments et les alertes. Des événements
   * peuvent arriver avant le retour de `meetingStart` : elle peut donc être définie quand `status` vaut encore null.
   */
  meetingId: number | null;
  /** Sa transcription jusqu'ici, dans l'ordre chronologique. */
  segments: MeetingSegment[];
  alerts: LiveAlert[];
  initialized: boolean;
  /** Écoute les événements de réunion une seule fois pour toute la durée de vie de l'app. */
  initialize: () => void;
  /** Affiche une réunion qui vient de démarrer, avant son premier statut. */
  started: (info: MeetingInfo) => void;
  /** La réunion a été arrêtée ici ; son dernier statut peut arriver plus tard. */
  stopped: () => void;
  dismissAlert: (kind: LiveAlert["kind"]) => void;
  /** Prend un événement de `meetingId` ; false quand une autre réunion est affichée. */
  accept: (meetingId: number) => boolean;
}

const idle = { status: null, meetingId: null, segments: [], alerts: [] };

/**
 * La réunion en cours d'enregistrement. Elle vit hors de l'écran pour que la transcription
 * et les alertes soient toujours là après un passage sur un autre écran.
 */
export const useMeetingLive = create<LiveStore>((set, get) => ({
  ...idle,
  initialized: false,

  accept: (meetingId) => {
    const { status, meetingId: current } = get();
    if (status && status.id !== meetingId) return false;
    // Premier événement d'une nouvelle réunion : ce qui appartenait à une autre disparaît.
    if (current !== meetingId) set({ meetingId, segments: [], alerts: [] });
    return true;
  },

  initialize: () => {
    if (get().initialized) return;
    set({ initialized: true });

    void listen(EVENTS.meetingStatus, (event) => {
      const parsed = parseMeetingStatus(event.payload);
      if (!parsed) return;
      const active = parsed.active;
      if (!active) {
        set(idle);
        return;
      }
      const { segments, alerts, meetingId } = get();
      const same = meetingId === active.id;
      set({
        status: active,
        meetingId: active.id,
        segments: same ? segments : [],
        alerts: resolveAlerts(same ? alerts : [], active),
      });
    }).catch(() => undefined);

    void listen(EVENTS.meetingSegment, (event) => {
      const parsed = parseMeetingSegmentEvent(event.payload);
      if (!parsed || !get().accept(parsed.meetingId)) return;
      set({ segments: mergeSegments(get().segments, [parsed.segment]) });
    }).catch(() => undefined);

    void listen(EVENTS.meetingAlert, (event) => {
      const parsed = parseMeetingAlert(event.payload);
      if (!parsed || !get().accept(parsed.meetingId)) return;
      set({ alerts: applyAlert(get().alerts, parsed) });
    }).catch(() => undefined);

    // Une réunion peut déjà tourner (démarrée avant l'ouverture de la fenêtre).
    meetingStatus()
      .then(async (current) => {
        const active = current.active;
        if (!active || !get().accept(active.id)) return;
        set({ status: active });
        const detail = await meetingGet(active.id);
        if (get().meetingId === active.id) {
          set({ segments: mergeSegments(get().segments, detail.segments) });
        }
      })
      .catch((e: unknown) => console.error("Failed to read the meeting status:", e));
  },

  started: (info) => {
    const { alerts, segments, meetingId, status } = get();
    const same = meetingId === info.id;
    set({
      // Un statut déjà reçu pour elle est plus récent que ce substitut.
      status:
        status?.id === info.id
          ? status
          : {
              id: info.id,
              elapsedMs: 0,
              micLevel: 0,
              systemLevel: 0,
              micSilentMs: 0,
              systemSilentMs: 0,
              pendingBlocks: 0,
              micOk: true,
              systemOk: true,
            },
      meetingId: info.id,
      segments: same ? segments : [],
      alerts: alertsForStart(alerts, meetingId, info.id),
    });
  },

  stopped: () => set(idle),

  dismissAlert: (kind) => set({ alerts: get().alerts.filter((a) => a.kind !== kind) }),
}));
