import type { ModelInfo } from "@/bindings";

/**
 * Les trois modèles de transcription de Voice (PRD §3), désignés par leur id
 * dans le catalogue du back (src-tauri/src/catalog/catalog.json). Les taux
 * d'erreur en français sont ceux de l'Open ASR Leaderboard cités dans le PRD.
 */
export interface VoiceModel {
  /** Identifiant du modèle dans le catalogue du back (`cohere-transcribe-03-2026`). */
  catalogId: string;
  /** Clé sous `models.roles.*` : la promesse de la carte. */
  role: "accurate" | "balanced" | "fast";
  /** Taux d'erreur de mots en français, en pourcentage. */
  werFr: number;
  /** Téléchargé en premier, pendant la configuration. */
  isDefault: boolean;
}

export const VOICE_MODELS: readonly VoiceModel[] = [
  { catalogId: "cohere-transcribe-03-2026", role: "accurate", werFr: 4.02, isDefault: true },
  { catalogId: "canary-1b-v2", role: "balanced", werFr: 4.79, isDefault: false },
  { catalogId: "parakeet-tdt-0.6b-v3", role: "fast", werFr: 5.4, isDefault: false },
];

export const DEFAULT_MODEL = VOICE_MODELS[0];

/**
 * Le back identifie un modèle par `<dépôt>/<fichier>`, avec un dépôt
 * `<propriétaire>/<id catalogue>-gguf` et le fichier en Q8_0. On reconnaît le
 * modèle à cette fin d'identifiant, sans figer le propriétaire du dépôt.
 */
export const isVoiceModelId = (model: VoiceModel, id: string): boolean =>
  id.endsWith(`/${model.catalogId}-gguf/${model.catalogId}-Q8_0.gguf`);

/** La fiche du back qui correspond à ce modèle, si son catalogue la liste. */
export const findVoiceModelInfo = <T extends { id: string }>(
  model: VoiceModel,
  models: readonly T[],
): T | undefined => models.find((m) => isVoiceModelId(model, m.id));

export type ModelCardState =
  | { kind: "missing" }
  | { kind: "downloading"; progress: number }
  | { kind: "checking" }
  | { kind: "downloaded" }
  | { kind: "active" }
  /** Le catalogue du back ne liste pas ce modèle. */
  | { kind: "unavailable" };

/** Ce qu'affiche une carte de modèle, d'après la liste des modèles du back et l'état du téléchargement. */
export const modelCardState = (
  info: ModelInfo | undefined,
  current: string,
  download: { downloading: boolean; verifying: boolean; progress: number },
): ModelCardState => {
  if (!info) return { kind: "unavailable" };
  if (download.verifying) return { kind: "checking" };
  if (download.downloading || info.is_downloading)
    return { kind: "downloading", progress: download.progress };
  if (!info.is_downloaded) return { kind: "missing" };
  return current === info.id ? { kind: "active" } : { kind: "downloaded" };
};

/** "4,02 %" avec la virgule décimale française. */
export const formatWer = (werFr: number): string =>
  `${new Intl.NumberFormat("fr-FR", { maximumFractionDigits: 2 }).format(werFr)} %`;
