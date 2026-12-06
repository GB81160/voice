import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import { appendPage, groupByDay, longDay, relativeDay } from "./grouping";

const at = (d: number, h = 12) => new Date(2026, 11, d, h).getTime();
const NOW = new Date(2026, 11, 3, 18);

test("les dictées se groupent par jour, du plus récent au plus ancien", () => {
  const groups = groupByDay([
    { id: 1, createdAt: at(3, 9) },
    { id: 2, createdAt: at(2) },
    { id: 3, createdAt: at(3, 15) },
  ]);
  assert.deepEqual(groups.map((g) => g.key), ["2026-12-03", "2026-12-02"]);
  assert.deepEqual(groups[0].items.map((i) => i.id), [3, 1]);
});

test("aujourd'hui, hier, puis une date en toutes lettres", () => {
  assert.equal(relativeDay(new Date(2026, 11, 3, 1), NOW), "today");
  assert.equal(relativeDay(new Date(2026, 11, 2, 23), NOW), "yesterday");
  assert.equal(relativeDay(new Date(2026, 10, 30), NOW), null);
  assert.equal(longDay(new Date(2026, 11, 1)), "Mardi 1 décembre");
});

test("une page ajoutée n'apporte pas de doublon", () => {
  assert.deepEqual(
    appendPage([{ id: 3 }, { id: 2 }], [{ id: 2 }, { id: 1 }]).map((i) => i.id),
    [3, 2, 1],
  );
});
