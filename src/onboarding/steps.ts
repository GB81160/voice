/**
 * Le premier lancement en six étapes : bienvenue,
 * micro avec un vumètre en direct, téléchargement des modèles, le raccourci, un essai dans un
 * faux e-mail, prêt.
 */
export const STEPS = ["welcome", "microphone", "models", "shortcut", "try", "done"] as const;
export type Step = (typeof STEPS)[number];

export const isStep = (value: unknown): value is Step =>
  STEPS.includes(value as Step);

export const nextStep = (step: Step): Step | null =>
  STEPS[STEPS.indexOf(step) + 1] ?? null;

export const previousStep = (step: Step): Step | null =>
  STEPS[STEPS.indexOf(step) - 1] ?? null;

/** Ce qui décide si une étape laisse la personne continuer. */
export interface StepContext {
  /** Windows refuse le micro aux applications de bureau. */
  micDenied: boolean;
  /** Le modèle par défaut est téléchargé, ou son téléchargement est en cours. */
  modelStarted: boolean;
}

export const canContinue = (step: Step, ctx: StepContext): boolean => {
  switch (step) {
    case "microphone":
      return !ctx.micDenied;
    case "models":
      // Le téléchargement continue en arrière-plan : inutile de l'attendre.
      return ctx.modelStarted;
    default:
      return true;
  }
};

/* ---------- Vumètre du micro ---------- */

/** Le niveau (0..1) au-dessus duquel le vumètre dit qu'il entend bien la personne. */
export const HEARD_THRESHOLD = 0.18;

/** Le plus fort des 16 niveaux du micro. */
export const peakLevel = (levels: readonly number[]): number =>
  levels.reduce((max, v) => (Number.isFinite(v) ? Math.max(max, Math.min(1, v)) : max), 0);

/* ---------- Test du raccourci ---------- */

/** Les touches du raccourci tenues en ce moment, par leur nom dans le raccourci. */
export const heldParts = (binding: string, pressed: ReadonlySet<string>): boolean[] =>
  binding
    .split("+")
    .map((p) => p.trim().toLowerCase())
    .filter(Boolean)
    .map((part) => pressed.has(part === "super" || part === "meta" || part === "win" ? "super" : part));

/** Un nom de touche DOM converti en partie de raccourci : "Control" → "ctrl", "Meta" → "super". */
export const bindingPart = (key: string): string => {
  switch (key) {
    case "Control":
      return "ctrl";
    case "Meta":
    case "OS":
      return "super";
    case "Shift":
      return "shift";
    case "Alt":
      return "alt";
    case " ":
      return "space";
    default:
      return key.toLowerCase();
  }
};

/* ---------- L'essai guidé ---------- */

export type TryState =
  | { kind: "waiting" }
  | { kind: "listening" }
  | { kind: "working" }
  | { kind: "success" }
  /** La transcription a eu lieu, mais le texte n'est pas arrivé dans le champ de test. */
  | { kind: "nothingTyped" }
  /** Le micro n'a envoyé que du silence. */
  | { kind: "silent" }
  /** Du son, mais aucun mot dedans. */
  | { kind: "noWords" }
  | { kind: "failed" };

export type TryEvent =
  | { type: "started" }
  | { type: "stopped" }
  | { type: "cancelled" }
  | {
      type: "completed";
      outcome: "typed" | "empty" | "silent" | "failed";
      /** Le champ de test contient du texte une fois le collage arrivé. */
      fieldHasText: boolean;
    };

/** L'état de l'étape d'essai après un événement d'enregistrement ou de transcription du back. */
export const tryReducer = (state: TryState, event: TryEvent): TryState => {
  switch (event.type) {
    case "started":
      return { kind: "listening" };
    case "stopped":
      return { kind: "working" };
    case "cancelled":
      return state.kind === "success" ? state : { kind: "waiting" };
    case "completed":
      switch (event.outcome) {
        case "typed":
          return event.fieldHasText ? { kind: "success" } : { kind: "nothingTyped" };
        case "silent":
          return { kind: "silent" };
        case "empty":
          return { kind: "noWords" };
        default:
          return { kind: "failed" };
      }
  }
};
