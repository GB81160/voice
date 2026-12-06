import type { DictionarySuggestion } from "@/bindings";
import type { OverlayPhase, OverlayStatePayload } from "@/lib/api/types";

/**
 * L'état de la barre flottante, piloté par les événements du back : `overlay-state`
 * (contrat §6) et ceux que le back envoie déjà (`show-overlay`,
 * `hide-overlay`, `recording-ready`, `overlay-notice`). Pur, donc testé.
 */
export interface BarState {
  /** Quelque chose est dessiné dans la fenêtre de la barre. */
  visible: boolean;
  phase: OverlayPhase;
  /** Le texte de l'erreur, dans la phase d'erreur. */
  message: string | null;
  /** Le moment où les échantillons du micro ont commencé à arriver ; le chrono compte à partir de là. */
  startedAt: number | null;
  /** Une courte carte au-dessus de la pilule (texte laissé dans le presse-papiers…). */
  notification: { text: string; at: number } | null;
  /** Le moment où l'erreur est apparue, pour la masquer après ERROR_MS. */
  errorAt: number | null;
  /** La dictée est une instruction du mode Commande (Ctrl+Win+Shift). */
  commandMode: boolean;
  /**
   * Le texte de l'erreur vient de `overlay-state` (le message français propre à Rust) :
   * un ancien `overlay-notice` ne doit pas le remplacer.
   */
  messageFromState: boolean;
  /** « Ajouter "X" au dictionnaire ? » après une correction, avec ses boutons. */
  suggestion: (DictionarySuggestion & { at: number }) | null;
}

export type BarEvent =
  | { type: "overlayState"; payload: OverlayStatePayload; now: number }
  | { type: "legacyShow"; payload: string; now: number }
  | { type: "legacyHide" }
  | { type: "recordingReady"; now: number }
  | { type: "notice"; level: "error" | "warning"; text: string; now: number }
  | { type: "dismissError" }
  | { type: "suggestion"; suggestion: DictionarySuggestion; now: number }
  | { type: "dismissSuggestion" }
  | { type: "tick"; now: number };

/** Une erreur reste 6 s, une notification aussi longtemps. */
export const ERROR_MS = 6000;
export const NOTIFICATION_MS = 6000;
/** Une suggestion du dictionnaire laisse le temps de la lire et de cliquer. */
export const SUGGESTION_MS = 10000;

export const initialBarState: BarState = {
  visible: false,
  phase: "idle",
  message: null,
  startedAt: null,
  notification: null,
  errorAt: null,
  commandMode: false,
  messageFromState: false,
  suggestion: null,
};

/** Les charges utiles `show-overlay` existantes, dans les phases du contrat. */
export const legacyPhase = (payload: string): OverlayPhase => {
  switch (payload) {
    case "recording":
    case "streaming":
      return "recording";
    case "processing":
      return "formatting";
    case "idle":
      return "idle";
    case "notice":
    case "live_notice":
      return "error";
    default:
      return "transcribing";
  }
};

const enter = (state: BarState, phase: OverlayPhase, message: string | null, now: number): BarState => ({
  ...state,
  visible: true,
  phase,
  message: phase === "error" ? (message ?? state.message) : null,
  // Un nouvel enregistrement relance le chrono ; il démarre dès que les échantillons arrivent.
  startedAt: phase === "recording" ? (state.phase === "recording" ? state.startedAt : null) : null,
  errorAt: phase === "error" ? now : null,
});

export const barReducer = (state: BarState, event: BarEvent): BarState => {
  switch (event.type) {
    case "overlayState": {
      const message = event.payload.message?.trim() ? event.payload.message : null;
      const next = enter(state, event.payload.state, message, event.now);
      next.commandMode = event.payload.commandMode === true;
      next.messageFromState = event.payload.state === "error" && message !== null;
      // Une nouvelle dictée remplace une suggestion restée de la précédente.
      if (event.payload.state !== "idle" && event.payload.state !== "error") next.suggestion = null;
      // overlay-state porte son propre début : l'enregistrement commence maintenant.
      if (event.payload.state === "recording" && state.phase !== "recording") next.startedAt = event.now;
      return next;
    }
    case "legacyShow": {
      const phase = legacyPhase(event.payload);
      // L'ancien événement ne remplace jamais une erreur que Rust a déjà formulée.
      if (state.messageFromState && state.phase === "error" && state.visible) return state;
      // Retour au repos : overlay-state l'a déjà dit, avec son indication.
      if (phase === "idle" && state.phase === "idle") return state;
      return { ...enter(state, phase, null, event.now), commandMode: false, messageFromState: false };
    }
    case "legacyHide":
      return { ...state, visible: false, startedAt: null, errorAt: null };
    case "recordingReady":
      return state.phase === "recording" ? { ...state, startedAt: event.now } : state;
    case "notice":
      // Le message propre à Rust (overlay-state) l'emporte sur le titre de l'ancien avis.
      if (state.messageFromState && state.phase === "error" && state.visible) return state;
      if (event.level === "warning") return { ...state, notification: { text: event.text, at: event.now } };
      return { ...state, visible: true, phase: "error", message: event.text, startedAt: null, errorAt: event.now };
    case "suggestion":
      return { ...state, suggestion: { ...event.suggestion, at: event.now } };
    case "dismissSuggestion":
      return state.suggestion ? { ...state, suggestion: null } : state;
    case "dismissError":
      return state.phase === "error"
        ? { ...state, visible: false, phase: "idle", errorAt: null, messageFromState: false }
        : state;
    case "tick": {
      let next = state;
      if (state.notification && event.now - state.notification.at >= NOTIFICATION_MS) {
        next = { ...next, notification: null };
      }
      if (state.phase === "error" && state.errorAt !== null && event.now - state.errorAt >= ERROR_MS) {
        next = { ...next, visible: false, phase: "idle", errorAt: null, messageFromState: false };
      }
      if (state.suggestion && event.now - state.suggestion.at >= SUGGESTION_MS) {
        next = { ...next, suggestion: null };
      }
      return next;
    }
  }
};

/** Les secondes écoulées depuis l'arrivée des premiers échantillons ; 0 avant. */
export const elapsedSeconds = (state: BarState, now: number): number =>
  state.phase === "recording" && state.startedAt !== null
    ? Math.max(0, Math.floor((now - state.startedAt) / 1000))
    : 0;

/** "00:07", "01:32". */
export const formatTimer = (seconds: number): string =>
  `${String(Math.floor(seconds / 60)).padStart(2, "0")}:${String(seconds % 60).padStart(2, "0")}`;

/**
 * Les hauteurs des barres (0..1) d'après les 16 niveaux du micro, lissées avec l'image
 * précédente pour que l'onde ne scintille pas.
 */
export const smoothLevels = (previous: readonly number[], levels: readonly number[], weight = 0.35): number[] =>
  previous.map((prev, i) => {
    const raw = Math.max(0, Math.min(1, levels[i] ?? 0));
    return prev * (1 - weight) + raw * weight;
  });
