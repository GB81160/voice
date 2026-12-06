/**
 * Ce que l'écran Modèles dit de chaque modèle de nettoyage (ids tirés de
 * `src-tauri/src/voice/llm/catalog.rs`). Le modèle recommandé est celui par défaut
 * du back (`DEFAULT_LLM_MODEL_ID`). Les chiffres de mémoire sont la VRAM mesurée sur une
 * carte AMD de 16 Go (3 décembre 2026).
 */
export type LlmRole = "recommended" | "alternative" | "light";

export interface LlmModelFacts {
  role: LlmRole;
  /** La mémoire graphique une fois chargé, en Go. */
  vramGb: number;
}

export const LLM_FACTS: Readonly<Record<string, LlmModelFacts>> = {
  "ministral-3-8b-instruct-2512": { role: "recommended", vramGb: 5.4 },
  "k2-horizon-7b": { role: "alternative", vramGb: 5.5 },
  "lfm3-1.7b": { role: "light", vramGb: 1.3 },
};

const ROLE_ORDER: readonly LlmRole[] = ["recommended", "alternative", "light"];

/** Les caractéristiques d'un modèle ; un id ajouté plus tard au catalogue compte comme une alternative. */
export const llmFacts = (id: string): LlmModelFacts =>
  LLM_FACTS[id] ?? { role: "alternative", vramGb: 0 };

/** Le modèle recommandé d'abord, puis l'alternative, puis le modèle léger. */
export const sortLlmModels = <T extends { id: string }>(models: readonly T[]): T[] =>
  [...models].sort(
    (a, b) => ROLE_ORDER.indexOf(llmFacts(a.id).role) - ROLE_ORDER.indexOf(llmFacts(b.id).role),
  );

/** "5,4 Go" avec la virgule décimale française. */
export const formatGb = (gb: number): string =>
  `${new Intl.NumberFormat("fr-FR", { maximumFractionDigits: 1 }).format(gb)} Go`;
