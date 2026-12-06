import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import {
  STEPS,
  bindingPart,
  canContinue,
  heldParts,
  isStep,
  nextStep,
  peakLevel,
  previousStep,
  tryReducer,
  type TryState,
} from "./steps";

test("six étapes, sans choix de langue", () => {
  assert.deepEqual([...STEPS], ["welcome", "microphone", "models", "shortcut", "try", "done"]);
});

test("on avance et on recule d'une étape à la fois", () => {
  assert.equal(nextStep("welcome"), "microphone");
  assert.equal(nextStep("shortcut"), "try");
  assert.equal(nextStep("done"), null);
  assert.equal(previousStep("models"), "microphone");
  assert.equal(previousStep("welcome"), null);
});

test("une étape enregistrée inconnue est refusée", () => {
  assert.equal(isStep("shortcut"), true);
  assert.equal(isStep("model"), false);
  assert.equal(isStep(null), false);
});

test("le micro refusé par Windows bloque l'étape micro", () => {
  const ok = { micDenied: false, modelStarted: false };
  assert.equal(canContinue("microphone", ok), true);
  assert.equal(canContinue("microphone", { ...ok, micDenied: true }), false);
});

test("on continue dès que le téléchargement a démarré", () => {
  assert.equal(canContinue("models", { micDenied: false, modelStarted: false }), false);
  assert.equal(canContinue("models", { micDenied: false, modelStarted: true }), true);
  assert.equal(canContinue("try", { micDenied: true, modelStarted: false }), true);
});

test("le vumètre retient le niveau le plus fort", () => {
  assert.equal(peakLevel([0.1, 0.4, 0.2]), 0.4);
  assert.equal(peakLevel([2, Number.NaN]), 1);
  assert.equal(peakLevel([]), 0);
});

test("les touches du raccourci s'allument une à une", () => {
  assert.equal(bindingPart("Control"), "ctrl");
  assert.equal(bindingPart("Meta"), "super");
  assert.deepEqual(heldParts("ctrl+super", new Set(["ctrl"])), [true, false]);
  assert.deepEqual(heldParts("ctrl+super", new Set(["ctrl", "super"])), [true, true]);
});

const run = (events: Parameters<typeof tryReducer>[1][]): TryState =>
  events.reduce(tryReducer, { kind: "waiting" } as TryState);

test("essai réussi : écoute, traitement, texte dans le champ", () => {
  assert.deepEqual(
    run([{ type: "started" }, { type: "stopped" }, { type: "completed", outcome: "typed", fieldHasText: true }]),
    { kind: "success" },
  );
});

test("texte collé ailleurs que dans le champ d'essai", () => {
  assert.equal(run([{ type: "completed", outcome: "typed", fieldHasText: false }]).kind, "nothingTyped");
});

test("micro muet, aucun mot, échec", () => {
  assert.equal(run([{ type: "completed", outcome: "silent", fieldHasText: false }]).kind, "silent");
  assert.equal(run([{ type: "completed", outcome: "empty", fieldHasText: false }]).kind, "noWords");
  assert.equal(run([{ type: "completed", outcome: "failed", fieldHasText: false }]).kind, "failed");
});

test("Échap annule l'écoute sans effacer un succès", () => {
  assert.equal(run([{ type: "started" }, { type: "cancelled" }]).kind, "waiting");
  assert.equal(tryReducer({ kind: "success" }, { type: "cancelled" }).kind, "success");
});
