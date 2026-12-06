import { commands } from "@/bindings";
import type {
  ActiveMeeting,
  MeetingDetail,
  MeetingDevices,
  MeetingInfo,
  MeetingSegment,
  MeetingStatus,
  SummaryState,
} from "@/bindings";
import { unwrap } from "./invoke";

export type {
  ActiveMeeting,
  MeetingDetail,
  MeetingDevices,
  MeetingInfo,
  MeetingSegment,
  MeetingStatus,
  SummaryState,
};

/**
 * Un micro ou une sortie : `{ id, name, isDefault }`. Lu depuis MeetingDevices
 * plutôt que par son nom, car bindings.ts a déjà un `AudioDevice` (les
 * micros de dictée, `{ index, name, is_default }`).
 */
export type MeetingDevice = MeetingDevices["inputs"][number];

/**
 * La réunion en cours telle que l'écran la lit. `micOk` / `systemOk` disent si une
 * source est captée ; tant que bindings.ts ne les a pas, ils peuvent être absents,
 * ce qui vaut captée.
 */
export type LiveMeeting = ActiveMeeting & { micOk?: boolean; systemOk?: boolean };

/** Les micros et les sorties (pour le son du PC), ceux par défaut de Windows signalés. */
export const meetingDevices = () => unwrap("meeting_devices", commands.meetingDevices());

/** Démarre une réunion ; un périphérique null désigne celui par défaut de Windows, un titre null un titre daté. */
export const meetingStart = (input: string | null, output: string | null, title: string | null) =>
  unwrap("meeting_start", commands.meetingStart(input, output, title));

/** Arrête la réunion en cours ; le résumé démarre en arrière-plan. */
export const meetingStop = () => unwrap("meeting_stop", commands.meetingStop());

export const meetingStatus = () => unwrap("meeting_status", commands.meetingStatus());

/** Toutes les réunions, la plus récente en premier. */
export const meetingList = () => unwrap("meeting_list", commands.meetingList());

/** Une réunion avec ses segments et son résumé. */
export const meetingGet = (id: number) => unwrap("meeting_get", commands.meetingGet(id));

export const meetingRename = (id: number, title: string) =>
  unwrap("meeting_rename", commands.meetingRename(id, title));

/** Réécrit le résumé ; le renvoie (il est aussi enregistré). */
export const meetingSummarize = (id: number) => unwrap("meeting_summarize", commands.meetingSummarize(id));

/** Efface la réunion, son audio, sa transcription et son résumé. */
export const meetingDelete = (id: number) => unwrap("meeting_delete", commands.meetingDelete(id));

/** Efface seulement l'audio ; la transcription et le résumé restent. */
export const meetingDeleteAudio = (id: number) => unwrap("meeting_delete_audio", commands.meetingDeleteAudio(id));

export const meetingExportMarkdown = (id: number, path: string) =>
  unwrap("meeting_export_markdown", commands.meetingExportMarkdown(id, path));
