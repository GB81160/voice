import { toDate } from "@/lib/api/invoke";
import type { Timestamp } from "@/lib/api/types";

const DAY_MS = 24 * 60 * 60 * 1000;

const startOfDay = (date: Date): Date =>
  new Date(date.getFullYear(), date.getMonth(), date.getDate());

/** Le jour calendaire local, au format "YYYY-MM-DD". */
export const dayKey = (date: Date): string => {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
};

export interface DayGroup<T> {
  key: string;
  /** Minuit local de ce jour. */
  date: Date;
  items: T[];
}

/** Les éléments groupés par jour local, jour le plus récent et élément le plus récent en premier. */
export const groupByDay = <T extends { id: number; createdAt: Timestamp }>(
  items: readonly T[],
): DayGroup<T>[] => {
  const time = (item: T) => toDate(item.createdAt).getTime();
  const groups = new Map<string, DayGroup<T>>();
  for (const item of [...items].sort((a, b) => time(b) - time(a) || b.id - a.id)) {
    const date = toDate(item.createdAt);
    const key = dayKey(date);
    let group = groups.get(key);
    if (!group) {
      group = { key, date: startOfDay(date), items: [] };
      groups.set(key, group);
    }
    group.items.push(item);
  }
  return [...groups.values()];
};

/** "today", "yesterday", ou null pour un jour plus ancien (affiché en date). */
export const relativeDay = (date: Date, now: Date = new Date()): "today" | "yesterday" | null => {
  const diff = Math.round((startOfDay(now).getTime() - startOfDay(date).getTime()) / DAY_MS);
  return diff === 0 ? "today" : diff === 1 ? "yesterday" : null;
};

const dayFormat = new Intl.DateTimeFormat("fr-FR", { weekday: "long", day: "numeric", month: "long" });

/** "Mardi 1 décembre" : le jour de la semaine avec une majuscule, en intertitre. */
export const longDay = (date: Date): string => {
  const label = dayFormat.format(date);
  return label.charAt(0).toUpperCase() + label.slice(1);
};

/** Ajoute une page à la liste, sans doublon (une dictée peut arriver entre-temps). */
export const appendPage = <T extends { id: number }>(current: readonly T[], page: readonly T[]): T[] => {
  const seen = new Set(current.map((item) => item.id));
  return [...current, ...page.filter((item) => !seen.has(item.id))];
};
