import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import { canErase, eraseArgs, toggleErase } from "./erase";

test("« tout » coche puis décoche chaque catégorie", () => {
  const all = toggleErase(new Set(), "all");
  assert.deepEqual(eraseArgs(all), ["dictations", "dictionary", "snippets", "notes"]);
  assert.equal(toggleErase(all, "all").size, 0);
  assert.deepEqual(eraseArgs(toggleErase(new Set(["notes"]), "dictations")), ["dictations", "notes"]);
});

test("effacer demande une catégorie et le mot EFFACER", () => {
  assert.equal(canErase(new Set(), "EFFACER"), false);
  assert.equal(canErase(new Set(["notes"]), "effacer "), true);
  assert.equal(canErase(new Set(["notes"]), "EFFACE"), false);
});
