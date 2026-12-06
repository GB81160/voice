import { create } from "zustand";
import { subscribeWithSelector } from "zustand/middleware";
import { produce } from "immer";
import { listen } from "@tauri-apps/api/event";
import { commands, type LlmModelInfo, type ModelInfo } from "@/bindings";
import i18n from "@/i18n";
import { notify, useNoticeStore } from "@/stores/noticeStore";

const downloadNoticeKey = (modelId: string) => `model-download:${modelId}`;

export interface DownloadProgress {
  model_id: string;
  downloaded: number;
  total: number;
  percentage: number;
  /** Mesuré par le back sur ce seul transfert ; null tant que la valeur est inconnue. */
  bytes_per_sec: number | null;
}

// Record plutôt que Set/Map, pour la compatibilité avec Immer
interface ModelsStore {
  models: ModelInfo[];
  currentModel: string;
  downloadingModels: Record<string, true>;
  verifyingModels: Record<string, true>;
  downloadProgress: Record<string, DownloadProgress>;
  loading: boolean;
  error: string | null;
  initialized: boolean;
  isRescanning: boolean;
  /**
   * Les modèles de nettoyage et du mode Commande (LLM). Leurs téléchargements envoient les mêmes
   * événements `model-download-*` que les modèles de transcription, avec l'id du LLM :
   * ils sont gardés ici, à part, pour que les deux ne se mélangent jamais.
   */
  llmModels: LlmModelInfo[];
  llmDownloading: Record<string, true>;
  llmVerifying: Record<string, true>;
  llmProgress: Record<string, DownloadProgress>;
  llmLoaded: boolean;

  // Actions
  initialize: () => Promise<void>;
  loadModels: () => Promise<void>;
  loadCurrentModel: () => Promise<void>;
  rescanLocalModels: () => Promise<void>;
  selectModel: (modelId: string) => Promise<boolean>;
  downloadModel: (modelId: string) => Promise<boolean>;
  cancelDownload: (modelId: string) => Promise<boolean>;
  deleteModel: (modelId: string) => Promise<boolean>;
  getModelInfo: (modelId: string) => ModelInfo | undefined;
  isModelDownloading: (modelId: string) => boolean;
  isModelVerifying: (modelId: string) => boolean;
  getDownloadProgress: (modelId: string) => DownloadProgress | undefined;
  loadLlmModels: () => Promise<void>;
  downloadLlm: (modelId: string) => Promise<boolean>;
  cancelLlmDownload: (modelId: string) => Promise<boolean>;
  selectLlm: (modelId: string) => Promise<string | null>;
  isLlmId: (modelId: string) => boolean;

  // Mutateurs internes
  setModels: (models: ModelInfo[]) => void;
  setCurrentModel: (modelId: string) => void;
  setError: (error: string | null) => void;
  setLoading: (loading: boolean) => void;
}

export const useModelStore = create<ModelsStore>()(
  subscribeWithSelector((set, get) => ({
    models: [],
    currentModel: "",
    downloadingModels: {},
    verifyingModels: {},
    downloadProgress: {},
    loading: true,
    error: null,
    initialized: false,
    isRescanning: false,
    llmModels: [],
    llmDownloading: {},
    llmVerifying: {},
    llmProgress: {},
    llmLoaded: false,

    // Mutateurs internes
    setModels: (models) => set({ models }),
    setCurrentModel: (currentModel) => set({ currentModel }),
    setError: (error) => set({ error }),
    setLoading: (loading) => set({ loading }),

    loadModels: async () => {
      try {
        const result = await commands.getAvailableModels();
        if (result.status === "ok") {
          set({ models: result.data, error: null });

          // Synchronise l'état des téléchargements depuis le back
          set(
            produce((state) => {
              const backendDownloading: Record<string, true> = {};
              result.data
                .filter((m) => m.is_downloading)
                .forEach((m) => {
                  backendDownloading[m.id] = true;
                });

              // Fusion : garde l'état du front s'il télécharge, ajoute l'état du back
              Object.keys(backendDownloading).forEach((id) => {
                state.downloadingModels[id] = true;
              });

              // Retire les modèles que le back dit NE PAS être en téléchargement ET
              // pour lesquels le front n'a pas de progression (terminés ou annulés)
              Object.keys(state.downloadingModels).forEach((id) => {
                if (!backendDownloading[id] && !state.downloadProgress[id]) {
                  delete state.downloadingModels[id];
                }
              });
            }),
          );
        } else {
          set({ error: `Failed to load models: ${result.error}` });
        }
      } catch (err) {
        set({ error: `Failed to load models: ${err}` });
      } finally {
        set({ loading: false });
      }
    },

    loadCurrentModel: async () => {
      try {
        const result = await commands.getCurrentModel();
        if (result.status === "ok") {
          set({ currentModel: result.data });
        }
      } catch (err) {
        console.error("Failed to load current model:", err);
      }
    },

    rescanLocalModels: async () => {
      set({ isRescanning: true });
      try {
        const result = await commands.rescanLocalModels();
        if (result.status !== "ok") {
          set({ error: `Failed to rescan models: ${result.error}` });
        }
        // En cas de succès, le back émet `models-updated`, qui recharge la liste
        // par l'écouteur enregistré dans initialize().
      } catch (err) {
        set({ error: `Failed to rescan models: ${err}` });
      } finally {
        set({ isRescanning: false });
      }
    },

    selectModel: async (modelId: string) => {
      try {
        set({ error: null });
        const result = await commands.setActiveModel(modelId);
        if (result.status === "ok") {
          set({ currentModel: modelId });
          return true;
        } else {
          set({ error: `Failed to switch to model: ${result.error}` });
          return false;
        }
      } catch (err) {
        set({ error: `Failed to switch to model: ${err}` });
        return false;
      }
    },

    downloadModel: async (modelId: string) => {
      try {
        useNoticeStore.getState().clearLocal(downloadNoticeKey(modelId));
        set({ error: null });
        set(
          produce((state) => {
            state.downloadingModels[modelId] = true;
            state.downloadProgress[modelId] = {
              model_id: modelId,
              downloaded: 0,
              total: 0,
              percentage: 0,
            };
          }),
        );
        const result = await commands.downloadModel(modelId);
        if (result.status !== "ok") {
          // Nettoyage de secours au cas où l'événement model-download-failed n'a pas été reçu
          // (par exemple écouteur pas encore enregistré). Le gestionnaire d'événement ne fait rien s'il
          // arrive après ce nettoyage, car supprimer des clés absentes est sans risque.
          set(
            produce((state) => {
              delete state.downloadingModels[modelId];
              delete state.downloadProgress[modelId];
            }),
          );
        }
        return result.status === "ok";
      } catch {
        // L'événement model-download-failed ne part pas pour les exceptions JS (par exemple une erreur IPC) :
        // on nettoie donc l'état ici pour éviter un indicateur de progression bloqué.
        set(
          produce((state) => {
            delete state.downloadingModels[modelId];
            delete state.downloadProgress[modelId];
          }),
        );
        return false;
      }
    },

    cancelDownload: async (modelId: string) => {
      try {
        set({ error: null });
        const result = await commands.cancelDownload(modelId);
        if (result.status === "ok") {
          set(
            produce((state) => {
              delete state.downloadingModels[modelId];
              delete state.downloadProgress[modelId];
            }),
          );

          // Recharge les modèles pour suivre l'état du back
          await get().loadModels();
          return true;
        } else {
          set({ error: `Failed to cancel download: ${result.error}` });
          return false;
        }
      } catch (err) {
        set({ error: `Failed to cancel download: ${err}` });
        return false;
      }
    },

    deleteModel: async (modelId: string) => {
      try {
        set({ error: null });
        const result = await commands.deleteModel(modelId);
        if (result.status === "ok") {
          await get().loadModels();
          await get().loadCurrentModel();
          return true;
        } else {
          set({ error: `Failed to delete model: ${result.error}` });
          return false;
        }
      } catch (err) {
        set({ error: `Failed to delete model: ${err}` });
        return false;
      }
    },

    getModelInfo: (modelId: string) => {
      return get().models.find((model) => model.id === modelId);
    },

    isModelDownloading: (modelId: string) => {
      return modelId in get().downloadingModels;
    },

    isModelVerifying: (modelId: string) => {
      return modelId in get().verifyingModels;
    },

    getDownloadProgress: (modelId: string) => {
      return get().downloadProgress[modelId];
    },

    isLlmId: (modelId: string) =>
      modelId in get().llmDownloading || get().llmModels.some((m) => m.id === modelId),

    loadLlmModels: async () => {
      try {
        const list = await commands.llmListModels();
        set(
          produce((state) => {
            state.llmModels = list;
            state.llmLoaded = true;
            for (const m of list) {
              if (m.downloading) state.llmDownloading[m.id] = true;
              else if (!state.llmProgress[m.id]) delete state.llmDownloading[m.id];
            }
          }),
        );
      } catch (err) {
        console.error("Failed to list the cleanup models:", err);
        set({ llmLoaded: true });
      }
    },

    downloadLlm: async (modelId: string) => {
      useNoticeStore.getState().clearLocal(downloadNoticeKey(modelId));
      set(
        produce((state) => {
          state.llmDownloading[modelId] = true;
          state.llmProgress[modelId] = { model_id: modelId, downloaded: 0, total: 0, percentage: 0, bytes_per_sec: null };
        }),
      );
      const clear = () =>
        set(
          produce((state) => {
            delete state.llmDownloading[modelId];
            delete state.llmVerifying[modelId];
            delete state.llmProgress[modelId];
          }),
        );
      try {
        // Se résout quand le téléchargement se termine (ou est annulé).
        const result = await commands.llmDownloadModel(modelId);
        clear();
        await get().loadLlmModels();
        if (result.status === "error") {
          notify({ title: i18n.t("errors.modelDownloadFailed"), detail: result.error, key: downloadNoticeKey(modelId) });
          return false;
        }
        return true;
      } catch (err) {
        console.error("Failed to download a cleanup model:", err);
        clear();
        return false;
      }
    },

    cancelLlmDownload: async (modelId: string) => {
      try {
        const result = await commands.llmCancelDownload(modelId);
        if (result.status === "error") return false;
        set(
          produce((state) => {
            delete state.llmDownloading[modelId];
            delete state.llmProgress[modelId];
          }),
        );
        await get().loadLlmModels();
        return true;
      } catch (err) {
        console.error("Failed to cancel a cleanup model download:", err);
        return false;
      }
    },

    /** Choisit le LLM ; renvoie le message du back quand il refuse. */
    selectLlm: async (modelId: string) => {
      try {
        const result = await commands.changeLlmModelSetting(modelId);
        if (result.status === "error") return result.error;
        await get().loadLlmModels();
        return null;
      } catch (err) {
        console.error("Failed to choose a cleanup model:", err);
        return String(err);
      }
    },

    initialize: async () => {
      if (get().initialized) return;

      const { loadModels, loadCurrentModel } = get();

      // Charge les données initiales
      await Promise.all([loadModels(), loadCurrentModel(), get().loadLlmModels()]);
      const isLlm = (modelId: string) => get().isLlmId(modelId);

      // Met en place les écouteurs d'événements
      listen<DownloadProgress>("model-download-progress", (event) => {
        const progress = event.payload;
        if (isLlm(progress.model_id)) {
          set(
            produce((state) => {
              state.llmDownloading[progress.model_id] = true;
              state.llmProgress[progress.model_id] = progress;
            }),
          );
          return;
        }
        set(
          produce((state) => {
            state.downloadProgress[progress.model_id] = progress;
          }),
        );
      });

      listen<string>("model-download-complete", (event) => {
        const modelId = event.payload;
        if (isLlm(modelId)) {
          set(
            produce((state) => {
              delete state.llmDownloading[modelId];
              delete state.llmVerifying[modelId];
              delete state.llmProgress[modelId];
            }),
          );
          void get().loadLlmModels();
          return;
        }
        set(
          produce((state) => {
            delete state.downloadingModels[modelId];
            delete state.verifyingModels[modelId];
            delete state.downloadProgress[modelId];
          }),
        );
        get().loadModels();
      });

      listen<{ model_id: string; error: string }>(
        "model-download-failed",
        (event) => {
          const { model_id: modelId, error } = event.payload;
          if (isLlm(modelId)) {
            set(
              produce((state) => {
                delete state.llmDownloading[modelId];
                delete state.llmVerifying[modelId];
                delete state.llmProgress[modelId];
              }),
            );
            void get().loadLlmModels();
            notify({ title: i18n.t("errors.modelDownloadFailed"), detail: error, key: downloadNoticeKey(modelId) });
            return;
          }
          set(
            produce((state) => {
              delete state.downloadingModels[modelId];
              delete state.verifyingModels[modelId];
              delete state.downloadProgress[modelId];
              state.error = error;
            }),
          );
          notify({
            title: i18n.t("errors.modelDownloadFailed"),
            detail: error,
            key: downloadNoticeKey(modelId),
          });
        },
      );

      listen<string>("model-verification-started", (event) => {
        const modelId = event.payload;
        if (isLlm(modelId)) {
          set(
            produce((state) => {
              state.llmVerifying[modelId] = true;
            }),
          );
          return;
        }
        set(
          produce((state) => {
            state.verifyingModels[modelId] = true;
          }),
        );
      });

      listen<string>("model-verification-completed", (event) => {
        const modelId = event.payload;
        if (isLlm(modelId)) {
          set(
            produce((state) => {
              delete state.llmVerifying[modelId];
            }),
          );
          return;
        }
        set(
          produce((state) => {
            delete state.verifyingModels[modelId];
          }),
        );
      });

      listen<string>("model-download-cancelled", (event) => {
        const modelId = event.payload;
        if (isLlm(modelId)) {
          set(
            produce((state) => {
              delete state.llmDownloading[modelId];
              delete state.llmVerifying[modelId];
              delete state.llmProgress[modelId];
            }),
          );
          void get().loadLlmModels();
          return;
        }
        set(
          produce((state) => {
            delete state.downloadingModels[modelId];
            delete state.verifyingModels[modelId];
            delete state.downloadProgress[modelId];
          }),
        );
      });

      listen<string>("model-deleted", () => {
        get().loadModels();
        get().loadCurrentModel();
      });

      listen("model-state-changed", () => {
        get().loadModels();
        get().loadCurrentModel();
      });

      listen("models-updated", () => {
        get().loadModels();
        get().loadCurrentModel();
      });

      set({ initialized: true });
    },
  })),
);
