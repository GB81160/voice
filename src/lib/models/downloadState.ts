import type { LlmModelInfo, ModelInfo } from "@/bindings";
import type { DownloadProgress } from "@/stores/modelStore";

export type DownloadState =
  | { state: "none" }
  | {
      state: "downloading";
      progress: number;
      etaSeconds: number | null;
      /** Les octets reçus jusqu'ici, sur `total` (0 tant que la taille est inconnue). */
      downloaded: number;
      total: number;
      /** null tant que la vitesse est inconnue. */
      bytesPerSec: number | null;
    }
  | { state: "checking" }
  | { state: "ready" }
  /** Il s'est arrêté avant la fin : en échec, ou interrompu par la fermeture de l'app. */
  | { state: "failed" };

/** Les parties du store des modèles d'où se lit l'état d'un téléchargement. */
interface DownloadSources {
  models: ModelInfo[];
  downloadingModels: Record<string, true>;
  verifyingModels: Record<string, true>;
  downloadProgress: Record<string, DownloadProgress>;
}

/** L'état, d'après ce que le store sait d'un modèle. */
const stateFrom = (
  verifying: boolean,
  downloading: boolean,
  p: DownloadProgress | undefined,
  downloaded: boolean,
): DownloadState => {
  if (verifying) return { state: "checking" };
  if (downloading) {
    const rate = p?.bytes_per_sec;
    return {
      state: "downloading",
      progress: p ? p.percentage / 100 : 0,
      etaSeconds:
        p && p.total > 0 && rate && rate > 0
          ? (p.total - p.downloaded) / rate
          : null,
      downloaded: p?.downloaded ?? 0,
      total: p?.total ?? 0,
      bytesPerSec: rate && rate > 0 ? rate : null,
    };
  }
  return downloaded ? { state: "ready" } : { state: "none" };
};

/** Où en est le téléchargement d'un modèle, par id de modèle de l'app. Jamais "failed" : le store ne le suit pas. */
export const downloadStateOf = (
  s: DownloadSources,
  id: string,
): DownloadState =>
  stateFrom(
    !!s.verifyingModels[id],
    !!s.downloadingModels[id],
    s.downloadProgress[id],
    !!s.models.find((m) => m.id === id)?.is_downloaded,
  );

/** Les parties du store des modèles d'où se lit l'état d'un téléchargement de LLM. */
interface LlmDownloadSources {
  llmModels: LlmModelInfo[];
  llmDownloading: Record<string, true>;
  llmVerifying: Record<string, true>;
  llmProgress: Record<string, DownloadProgress>;
}

/** Comme downloadStateOf, pour un modèle de nettoyage (LLM). */
export const llmDownloadStateOf = (
  s: LlmDownloadSources,
  id: string,
): DownloadState => {
  const info = s.llmModels.find((m) => m.id === id);
  return stateFrom(
    !!s.llmVerifying[id],
    !!s.llmDownloading[id] || !!info?.downloading,
    s.llmProgress[id],
    !!info?.downloaded,
  );
};

/** Le modèle que le back liste en premier est celui par défaut. */
export const defaultLlm = (models: readonly LlmModelInfo[]): LlmModelInfo | undefined => models[0];
