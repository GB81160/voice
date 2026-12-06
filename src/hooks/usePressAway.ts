import { useEffect, useRef, type RefObject } from "react";

/**
 * Tant que `active` est vrai, un appui n'importe où hors de `inside` appelle `onAway` avec
 * sa cible, avant que l'appui n'atteigne quoi que ce soit d'autre.
 */
export const usePressAway = (
  active: boolean,
  inside: RefObject<HTMLElement | null>,
  onAway: (target: Node) => void,
) => {
  const away = useRef(onAway);
  away.current = onAway;
  useEffect(() => {
    if (!active) return;
    const onDown = (ev: PointerEvent) => {
      const target = ev.target as Node;
      if (!inside.current?.contains(target)) away.current(target);
    };
    document.addEventListener("pointerdown", onDown, true);
    return () => document.removeEventListener("pointerdown", onDown, true);
  }, [active, inside]);
};
