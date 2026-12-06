import { toDate } from "@/lib/api/invoke";
import type { Timestamp } from "@/lib/api/types";

/** Les ordres de tri des listes du dictionnaire et des snippets. */
export const SORT_ORDERS = ["alpha", "newest", "oldest", "starred"] as const;
export type SortOrder = (typeof SORT_ORDERS)[number];

interface Sortable {
  id: number;
  createdAt: Timestamp;
  starred?: boolean;
}

const collator = new Intl.Collator("fr", { sensitivity: "base", numeric: true });

/**
 * Trie une copie de `items`. `label` donne le texte trié par ordre alphabétique.
 * "starred" place les favoris en premier, puis l'ordre alphabétique.
 */
export const sortItems = <T extends Sortable>(
  items: readonly T[],
  order: SortOrder,
  label: (item: T) => string,
): T[] => {
  const time = (item: T) => toDate(item.createdAt).getTime();
  const alpha = (a: T, b: T) => collator.compare(label(a), label(b)) || a.id - b.id;
  const copy = [...items];
  switch (order) {
    case "alpha":
      return copy.sort(alpha);
    case "newest":
      return copy.sort((a, b) => time(b) - time(a) || b.id - a.id);
    case "oldest":
      return copy.sort((a, b) => time(a) - time(b) || a.id - b.id);
    case "starred":
      return copy.sort((a, b) => Number(!!b.starred) - Number(!!a.starred) || alpha(a, b));
  }
};

/** La forme d'un texte insensible à la casse et aux accents, pour la recherche. */
export const normalizeForSearch = (text: string): string =>
  text
    .normalize("NFD")
    .replace(/\p{Diacritic}/gu, "")
    .toLocaleLowerCase("fr");

/** Garde les éléments dont un des textes contient `query`, sans tenir compte des accents ni de la casse. */
export const filterItems = <T>(
  items: readonly T[],
  query: string,
  texts: (item: T) => (string | null | undefined)[],
): T[] => {
  const q = normalizeForSearch(query.trim());
  if (!q) return [...items];
  return items.filter((item) =>
    texts(item).some((text) => !!text && normalizeForSearch(text).includes(q)),
  );
};

/* ---------- Sélection multiple ---------- */

export const toggleSelected = (selected: ReadonlySet<number>, id: number): Set<number> => {
  const next = new Set(selected);
  if (next.has(id)) next.delete(id);
  else next.add(id);
  return next;
};

/** Retire les ids qui ne sont plus dans la liste (après une suppression ou un rechargement). */
export const pruneSelected = (
  selected: ReadonlySet<number>,
  items: readonly { id: number }[],
): Set<number> => {
  const ids = new Set(items.map((item) => item.id));
  return new Set([...selected].filter((id) => ids.has(id)));
};
