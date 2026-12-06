import { useCallback, useEffect, useState, type Dispatch, type SetStateAction } from "react";

export interface Collection<T> {
  items: T[];
  loading: boolean;
  error: boolean;
  /** Le back n'a pas encore la commande. */
  missing: boolean;
  reload: () => Promise<void>;
  setItems: Dispatch<SetStateAction<T[]>>;
}

/** Charge une liste depuis le back une fois, puis à la demande (après chaque changement). */
export const useCollection = <T>(load: () => Promise<T[]>): Collection<T> => {
  const [items, setItems] = useState<T[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(false);
  const [missing, setMissing] = useState(false);

  const reload = useCallback(async () => {
    try {
      setItems(await load());
      setError(false);
      setMissing(false);
    } catch (e) {
      console.error("Failed to load a list:", e);
      setError(true);
      setMissing(e instanceof Error && "missing" in e && (e as { missing: unknown }).missing === true);
    } finally {
      setLoading(false);
    }
  }, [load]);

  useEffect(() => {
    void reload();
  }, [reload]);

  return { items, loading, error, missing, reload, setItems };
};
