import { create } from "zustand";
import {
  commands,
  events,
  type Notice,
  type NoticeLevel,
  type NoticeSource,
} from "@/bindings";

/** Un message venu du front, que le back ne détient donc pas. */
export interface LocalNotice {
  id: string;
  level: NoticeLevel;
  title: string;
  detail?: string;
  action?: { label: string; onClick: () => void };
  /** Attend dans le pied de page après son toast, comme un avis du back. */
  kept: boolean;
}

export interface NotifyOptions {
  title: string;
  detail?: string;
  level?: NoticeLevel;
  action?: LocalNotice["action"];
  /**
   * Garde l'avis dans le pied de page jusqu'à ce qu'il soit fermé ou effacé avec cette
   * clé. Sans clé, c'est le résultat d'un clic, et il se termine avec son toast.
   */
  key?: string;
}

// Le seul endroit où le front gère les avis. Un nouvel avis apparaît en toast.
// Le fermer y met fin ; sinon le toast expire et un avis gardé attend
// dans le pied de page, qui peut ouvrir la liste complète.
interface NoticeStore {
  // Reflète les avis actifs du back, le plus récent en premier.
  notices: Notice[];
  // Le plus récent en premier.
  local: LocalNotice[];
  // Ce qui est affiché en ce moment : la source d'un avis, ou l'id d'un avis local.
  toasts: string[];
  panelOpen: boolean;
  // Décide où se place la carte : il n'y a pas de pied de page pendant le premier lancement.
  footerShown: boolean;
  initialized: boolean;
  initialize: () => Promise<void>;
  notify: (options: NotifyOptions) => void;
  openPanel: () => void;
  /** Retire tout de l'écran. Les avis gardés attendent dans le pied de page. */
  hide: () => void;
  /** Termine un avis du back : ici, dans la zone de notification et dans le pied de page. */
  dismiss: (notice: Notice) => void;
  clearLocal: (id: string) => void;
  setFooterShown: (shown: boolean) => void;
}

// Retire les toasts dont l'avis est terminé, et ferme le panneau une fois vide.
const prune = (
  state: Pick<NoticeStore, "notices" | "local" | "toasts" | "panelOpen">,
) => ({
  ...state,
  toasts: state.toasts.filter(
    (id) =>
      state.local.some((notice) => notice.id === id) ||
      state.notices.some((notice) => notice.source === id),
  ),
  panelOpen: state.panelOpen && state.notices.length + state.local.length > 0,
});

export const useNoticeStore = create<NoticeStore>()((set, get) => ({
  notices: [],
  local: [],
  toasts: [],
  panelOpen: false,
  footerShown: false,
  initialized: false,

  initialize: async () => {
    if (get().initialized) return;
    set({ initialized: true });

    // Écoute d'abord pour ne rien manquer. Un événement l'emporte ensuite sur l'instantané,
    // qui a pu être lu avant lui.
    let changed = false;
    await events.noticesChanged.listen(({ payload: { notices, raised } }) => {
      changed = true;
      set(({ toasts, panelOpen, local }) => {
        // Le panneau ouvert l'affiche déjà.
        const popped: NoticeSource[] =
          raised && !panelOpen ? [raised.source] : [];
        return prune({
          notices,
          local,
          toasts: [...new Set([...toasts, ...popped])],
          panelOpen,
        });
      });
    });
    const notices = await commands.getActiveNotices();
    if (!changed) set({ notices });
  },

  notify: ({ title, detail, level = "error", action, key }) =>
    set(({ local, toasts, panelOpen }) => {
      // Le même échec deux fois ne fait qu'une ligne.
      const id = key ?? `${title}|${detail ?? ""}`;
      return {
        local: [
          { id, level, title, detail, action, kept: key !== undefined },
          ...local.filter((notice) => notice.id !== id),
        ],
        toasts: panelOpen ? toasts : [...new Set([...toasts, id])],
      };
    }),

  openPanel: () => set({ panelOpen: true, toasts: [] }),

  hide: () =>
    set(({ local }) => ({
      panelOpen: false,
      toasts: [],
      local: local.filter((notice) => notice.kept),
    })),

  dismiss: (notice) => {
    commands.dismissNotice(notice.source, notice.code);
  },

  clearLocal: (id) =>
    set((state) =>
      prune({
        ...state,
        local: state.local.filter((notice) => notice.id !== id),
      }),
    ),

  setFooterShown: (footerShown) => set({ footerShown }),
}));

/** Affiche un message venu du front. C'est le seul toast de l'app. */
export const notify = (options: NotifyOptions) =>
  useNoticeStore.getState().notify(options);
