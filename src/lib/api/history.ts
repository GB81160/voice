import { commands } from "@/bindings";
import { unwrap } from "./invoke";
import type { HistoryItem } from "./types";

/** La plus grande page que renvoie le back. */
export const HISTORY_MAX_PAGE = 200;

/**
 * Une page des dictées des 30 derniers jours, la plus récente en premier, filtrées par `query`
 * (casse et accents ignorés) s'il est fourni. Au-delà de HISTORY_MAX_PAGE, elle demande
 * plusieurs pages à la suite.
 */
export const historyList = async (query: string | null, offset: number, limit: number): Promise<HistoryItem[]> => {
  const items: HistoryItem[] = [];
  while (items.length < limit) {
    const size = Math.min(limit - items.length, HISTORY_MAX_PAGE);
    const page = await unwrap("history_list", commands.historyList(query, offset + items.length, size));
    items.push(...page);
    if (page.length < size) break;
  }
  return items;
};

export const historyDelete = (id: number) => unwrap("history_delete", commands.historyDelete(id));

/** Supprime toutes les dictées ; les statistiques restent. */
export const historyClear = () => unwrap("history_clear", commands.historyClear());

/** La transcription d'une dictée avant nettoyage. */
export const historyRaw = (id: number) => unwrap("history_raw", commands.historyRaw(id));
