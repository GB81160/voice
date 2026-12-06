import { useEffect, useState } from "react";
import { events } from "@/bindings";
import { statsGet } from "@/lib/api/stats";
import type { Stats } from "@/lib/api/types";

/** Les statistiques de l'écran d'accueil ; `stats-updated` apporte les nouvelles valeurs. */
export const useStats = (): { stats: Stats | null; error: boolean } => {
  const [stats, setStats] = useState<Stats | null>(null);
  const [error, setError] = useState(false);

  useEffect(() => {
    let alive = true;
    statsGet()
      .then((next) => {
        if (!alive) return;
        setStats(next);
        setError(false);
      })
      .catch((e: unknown) => {
        console.error("Failed to load statistics:", e);
        if (alive) setError(true);
      });
    return () => {
      alive = false;
    };
  }, []);

  useEffect(() => {
    const off = events.statsUpdated.listen((event) => {
      setStats(event.payload);
      setError(false);
    });
    return () => {
      void off.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, []);

  return { stats, error };
};
