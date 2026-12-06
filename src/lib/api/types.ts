/**
 * Types du contrat back ↔ interface.
 * Ils viennent de src/bindings.ts (généré par tauri-specta) ; ce fichier ne fait
 * que leur donner les noms qu'utilise l'interface et lister leurs valeurs.
 */
import type {
  AppFamily,
  BarPhase,
  DictionaryEntry,
  EraseCategory,
  HistoryItem,
  ImportReport,
  Note,
  OverlayState,
  Snippet,
  StyleCleanupLevel,
  StyleConfig,
  StyleFamily,
  StyleTone,
  VoiceStats,
} from "@/bindings";

export type { DictionaryEntry, EraseCategory, HistoryItem, ImportReport, Note, Snippet, StyleFamily };

/** Une date venue du back : millisecondes Unix (`toDate` lit aussi des formes plus anciennes). */
export type Timestamp = string | number;

export type StyleFamilyId = AppFamily;
export type Tone = StyleTone;
export type CleanupLevel = StyleCleanupLevel;
export type StyleState = StyleConfig;
export type Stats = VoiceStats;

export const STYLE_FAMILIES = ["email", "chat", "documents", "code", "other"] as const satisfies readonly AppFamily[];
export const TONES = ["formal", "neutral", "casual"] as const satisfies readonly StyleTone[];
export const CLEANUP_LEVELS = ["none", "light", "medium"] as const satisfies readonly StyleCleanupLevel[];
export const ERASE_CATEGORIES = ["dictations", "dictionary", "snippets", "notes"] as const satisfies readonly EraseCategory[];

/** Les états de la barre flottante, d'après l'événement `overlay-state`. */
export type OverlayPhase = BarPhase;
export const OVERLAY_PHASES = ["idle", "recording", "transcribing", "formatting", "error"] as const satisfies readonly BarPhase[];

/** Une charge utile `overlay-state` (OverlayState) ; les champs manquants valent vide. */
export type OverlayStatePayload = {
  state: OverlayState["state"];
  message?: OverlayState["message"];
  commandMode?: OverlayState["commandMode"];
};
