import type { HitArea } from "@/bindings";

/** Une boîte telle que la donne getBoundingClientRect. */
export interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * Les rectangles de la fenêtre de la barre qui prennent la souris (la pilule, la
 * carte de notification), en pixels CSS entiers arrondis vers l'extérieur pour ne perdre
 * aucun bord cliquable. Les boîtes vides (éléments masqués) sont écartées.
 */
export const hitAreasOf = (boxes: readonly Box[]): HitArea[] =>
  boxes
    .filter((b) => b.width > 0 && b.height > 0)
    .map((b) => {
      const x = Math.floor(b.x);
      const y = Math.floor(b.y);
      return { x, y, width: Math.ceil(b.x + b.width) - x, height: Math.ceil(b.y + b.height) - y };
    });

/** Si deux listes de zones sont identiques, pour éviter des appels inutiles. */
export const sameAreas = (a: readonly HitArea[], b: readonly HitArea[]): boolean =>
  a.length === b.length &&
  a.every((r, i) => r.x === b[i].x && r.y === b[i].y && r.width === b[i].width && r.height === b[i].height);
