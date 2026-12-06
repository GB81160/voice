import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import { filterItems, pruneSelected, sortItems, toggleSelected } from "./collection";

const items = [
  { id: 1, name: "Zoé", createdAt: "2026-12-01T10:00:00Z", starred: false },
  { id: 2, name: "écran", createdAt: "2026-12-03T10:00:00Z", starred: true },
  { id: 3, name: "Agen", createdAt: "2026-11-20T10:00:00Z", starred: false },
];
const ids = (list: { id: number }[]) => list.map((i) => i.id);

test("tri alphabétique à la française, accents compris", () => {
  assert.deepEqual(ids(sortItems(items, "alpha", (i) => i.name)), [3, 2, 1]);
});

test("tri par date, du plus récent ou du plus ancien", () => {
  assert.deepEqual(ids(sortItems(items, "newest", (i) => i.name)), [2, 1, 3]);
  assert.deepEqual(ids(sortItems(items, "oldest", (i) => i.name)), [3, 1, 2]);
});

test("favoris d'abord, puis ordre alphabétique", () => {
  assert.deepEqual(ids(sortItems(items, "starred", (i) => i.name)), [2, 3, 1]);
});

test("le tri ne modifie pas la liste d'origine", () => {
  sortItems(items, "alpha", (i) => i.name);
  assert.deepEqual(ids(items), [1, 2, 3]);
});

test("la recherche ignore accents et majuscules", () => {
  assert.deepEqual(ids(filterItems(items, "ECRAN", (i) => [i.name])), [2]);
  assert.deepEqual(ids(filterItems(items, "  ", (i) => [i.name])), [1, 2, 3]);
  assert.deepEqual(ids(filterItems(items, "zz", (i) => [i.name, null])), []);
});

test("sélection multiple : cocher, décocher, oublier les supprimés", () => {
  let selected = toggleSelected(new Set(), 1);
  selected = toggleSelected(selected, 3);
  assert.deepEqual([...selected], [1, 3]);
  selected = toggleSelected(selected, 1);
  assert.deepEqual([...selected], [3]);
  assert.deepEqual([...pruneSelected(new Set([1, 9]), items)], [1]);
});
