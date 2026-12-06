import { useCallback, useEffect, useRef, useState } from "react";
import { historyClear, historyDelete, historyList } from "@/lib/api/history";
import { EVENTS, onEvents } from "@/lib/api/events";
import type { HistoryItem } from "@/lib/api/types";
import { appendPage } from "./grouping";

export interface HistoryList {
  items: HistoryItem[];
  loading: boolean;
  error: boolean;
  hasMore: boolean;
  loadingMore: boolean;
  loadMore: () => void;
  remove: (id: number) => Promise<boolean>;
  clear: () => Promise<boolean>;
  reload: () => void;
}

/**
 * Une liste de dictées page par page, la plus récente en premier, cherchée côté back.
 * Elle se recharge quand le back signale que l'historique a changé.
 */
export const useHistoryList = (query: string, pageSize = 40): HistoryList => {
  const [items, setItems] = useState<HistoryItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState(false);
  const [hasMore, setHasMore] = useState(false);
  const [debounced, setDebounced] = useState(query);
  const [version, setVersion] = useState(0);
  const shown = useRef(pageSize);

  useEffect(() => {
    const timer = setTimeout(() => setDebounced(query), 200);
    return () => clearTimeout(timer);
  }, [query]);

  // Une nouvelle recherche repart d'une seule page.
  useEffect(() => {
    shown.current = pageSize;
  }, [debounced, pageSize]);

  useEffect(() => {
    let alive = true;
    const limit = shown.current;
    historyList(debounced.trim() || null, 0, limit)
      .then((page) => {
        if (!alive) return;
        setItems(page);
        setHasMore(page.length >= limit);
        setError(false);
      })
      .catch((e: unknown) => {
        console.error("Failed to load history:", e);
        if (alive) setError(true);
      })
      .finally(() => alive && setLoading(false));
    return () => {
      alive = false;
    };
  }, [debounced, version]);

  useEffect(() => onEvents([EVENTS.historyUpdated], () => setVersion((v) => v + 1)), []);

  const loadMore = useCallback(() => {
    if (loadingMore) return;
    setLoadingMore(true);
    historyList(debounced.trim() || null, items.length, pageSize)
      .then((page) => {
        setItems((current) => appendPage(current, page));
        shown.current = items.length + page.length;
        setHasMore(page.length >= pageSize);
      })
      .catch((e: unknown) => console.error("Failed to load more history:", e))
      .finally(() => setLoadingMore(false));
  }, [debounced, items.length, loadingMore, pageSize]);

  const remove = useCallback(async (id: number) => {
    try {
      await historyDelete(id);
      setItems((current) => current.filter((item) => item.id !== id));
      return true;
    } catch (e) {
      console.error("Failed to delete a dictation:", e);
      return false;
    }
  }, []);

  const clear = useCallback(async () => {
    try {
      await historyClear();
      setItems([]);
      setHasMore(false);
      return true;
    } catch (e) {
      console.error("Failed to clear history:", e);
      setVersion((v) => v + 1);
      return false;
    }
  }, []);

  const reload = useCallback(() => {
    setLoading(true);
    setVersion((v) => v + 1);
  }, []);

  return { items, loading, error, hasMore, loadingMore, loadMore, remove, clear, reload };
};
