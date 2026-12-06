import { ERASE_CATEGORIES, type EraseCategory } from "@/lib/api/types";

/** Le mot à taper pour confirmer un effacement. */
export const ERASE_WORD = "EFFACER";

export type EraseChoice = EraseCategory | "all";

/** Coche ou décoche une catégorie ; "all" les coche ou les décoche toutes. */
export const toggleErase = (selected: ReadonlySet<EraseCategory>, choice: EraseChoice): Set<EraseCategory> => {
  if (choice === "all") {
    return selected.size === ERASE_CATEGORIES.length ? new Set() : new Set(ERASE_CATEGORIES);
  }
  const next = new Set(selected);
  if (next.has(choice)) next.delete(choice);
  else next.add(choice);
  return next;
};

/** Le bouton d'effacement marche dès que quelque chose est coché et que le mot est tapé. */
export const canErase = (selected: ReadonlySet<EraseCategory>, typed: string): boolean =>
  selected.size > 0 && typed.trim().toLocaleUpperCase("fr") === ERASE_WORD;

/** Les catégories dans l'ordre du contrat, pour la commande. */
export const eraseArgs = (selected: ReadonlySet<EraseCategory>): EraseCategory[] =>
  ERASE_CATEGORIES.filter((c) => selected.has(c));
