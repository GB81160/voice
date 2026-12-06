import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import { formatGb, llmFacts, sortLlmModels } from "./llmModels";

test("Ministral est le modèle de mise en forme recommandé, affiché en premier", () => {
  assert.equal(llmFacts("ministral-3-8b-instruct-2512").role, "recommended");
  assert.equal(llmFacts("lfm3-1.7b").role, "light");
  const sorted = sortLlmModels([{ id: "lfm3-1.7b" }, { id: "k2-horizon-7b" }, { id: "ministral-3-8b-instruct-2512" }]);
  assert.deepEqual(
    sorted.map((m) => m.id),
    ["ministral-3-8b-instruct-2512", "k2-horizon-7b", "lfm3-1.7b"],
  );
});

test("un modèle inconnu passe pour une alternative", () => {
  assert.equal(llmFacts("autre").role, "alternative");
});

test("la mémoire s'écrit à la française", () => {
  assert.equal(formatGb(5.4).replace(/\s/g, " "), "5,4 Go");
});
