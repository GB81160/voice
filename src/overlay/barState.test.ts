import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import {
  ERROR_MS,
  barReducer,
  elapsedSeconds,
  formatTimer,
  initialBarState,
  legacyPhase,
  smoothLevels,
  type BarEvent,
  type BarState,
} from "./barState";

const run = (events: BarEvent[], from: BarState = initialBarState) => events.reduce(barReducer, from);

test("overlay-state fait passer par écoute, transcription, mise en forme", () => {
  const listening = run([{ type: "overlayState", payload: { state: "recording" }, now: 1000 }]);
  assert.equal(listening.visible, true);
  assert.equal(listening.phase, "recording");
  assert.equal(elapsedSeconds(listening, 8500), 7);
  const formatting = run(
    [
      { type: "overlayState", payload: { state: "transcribing" }, now: 9000 },
      { type: "overlayState", payload: { state: "formatting" }, now: 9500 },
    ],
    listening,
  );
  assert.equal(formatting.phase, "formatting");
  assert.equal(elapsedSeconds(formatting, 9600), 0);
});

test("les événements existants pilotent aussi la barre", () => {
  assert.equal(legacyPhase("streaming"), "recording");
  assert.equal(legacyPhase("processing"), "formatting");
  assert.equal(legacyPhase("transcribing"), "transcribing");
  const shown = run([{ type: "legacyShow", payload: "recording", now: 0 }]);
  // Le chrono attend que le micro envoie du son.
  assert.equal(elapsedSeconds(shown, 5000), 0);
  const ready = barReducer(shown, { type: "recordingReady", now: 2000 });
  assert.equal(elapsedSeconds(ready, 5000), 3);
  assert.equal(barReducer(ready, { type: "legacyHide" }).visible, false);
});

test("une erreur s'affiche avec son message puis disparaît après 6 s", () => {
  const error = run([{ type: "overlayState", payload: { state: "error", message: "Aucun micro" }, now: 100 }]);
  assert.equal(error.message, "Aucun micro");
  assert.equal(barReducer(error, { type: "tick", now: 100 + ERROR_MS - 1 }).visible, true);
  const gone = barReducer(error, { type: "tick", now: 100 + ERROR_MS });
  assert.equal(gone.visible, false);
  assert.equal(gone.phase, "idle");
});

test("un avertissement devient une notification au-dessus, sans couper l'écoute", () => {
  const listening = run([{ type: "overlayState", payload: { state: "recording" }, now: 0 }]);
  const noted = barReducer(listening, { type: "notice", level: "warning", text: "Texte copié", now: 10 });
  assert.equal(noted.phase, "recording");
  assert.equal(noted.notification?.text, "Texte copié");
  assert.equal(barReducer(noted, { type: "tick", now: 7000 }).notification, null);
  const failed = barReducer(listening, { type: "notice", level: "error", text: "Échec", now: 10 });
  assert.equal(failed.phase, "error");
});

test("le chrono s'écrit mm:ss et la forme d'onde est lissée", () => {
  assert.equal(formatTimer(7), "00:07");
  assert.equal(formatTimer(92), "01:32");
  assert.deepEqual(smoothLevels([0, 1], [1, 0], 0.5), [0.5, 0.5]);
  assert.deepEqual(smoothLevels([0], [3]), [0.35]);
});

test("le mode commande suit l'état envoyé par le backend", () => {
  const command = run([{ type: "overlayState", payload: { state: "recording", message: null, commandMode: true }, now: 0 }]);
  assert.equal(command.commandMode, true);
  const plain = barReducer(command, { type: "overlayState", payload: { state: "recording" }, now: 5 });
  assert.equal(plain.commandMode, false);
});

test("le message français de Rust prime sur l'ancien avis de collage", () => {
  const failed = run([
    { type: "overlayState", payload: { state: "error", message: "Je n'ai pas pu coller : le texte est dans ton historique." }, now: 0 },
  ]);
  const after = barReducer(failed, { type: "notice", level: "error", text: "Le texte n'a pas pu être collé", now: 5 });
  assert.equal(after.message, "Je n'ai pas pu coller : le texte est dans ton historique.");
  assert.equal(barReducer(failed, { type: "notice", level: "warning", text: "Collage", now: 5 }).notification, null);
  assert.equal(barReducer(failed, { type: "legacyShow", payload: "notice", now: 5 }).message, after.message);
  // Sans message de Rust, l'avis s'affiche comme avant.
  const plain = run([{ type: "notice", level: "error", text: "Le texte n'a pas pu être collé", now: 0 }]);
  assert.equal(plain.message, "Le texte n'a pas pu être collé");
});

test("une suggestion du dictionnaire reste 10 s, et part avec une nouvelle dictée", () => {
  const suggestion = { word: "Kubernetes", replacementOf: "cube air net", message: "Ajouter « Kubernetes » au dictionnaire ?" };
  const shown = run([{ type: "suggestion", suggestion, now: 0 }]);
  assert.equal(shown.suggestion?.word, "Kubernetes");
  assert.notEqual(barReducer(shown, { type: "tick", now: 9000 }).suggestion, null);
  assert.equal(barReducer(shown, { type: "tick", now: 10000 }).suggestion, null);
  assert.equal(barReducer(shown, { type: "dismissSuggestion" }).suggestion, null);
  assert.equal(barReducer(shown, { type: "overlayState", payload: { state: "recording" }, now: 1 }).suggestion, null);
});

test("une dictée annulée ramène la barre au repos, pas en transcription", () => {
  const cancelled = run([
    { type: "overlayState", payload: { state: "recording" }, now: 1000 },
    { type: "legacyShow", payload: "recording", now: 1000 },
    { type: "overlayState", payload: { state: "idle", message: "Appuie sur Ctrl + Win pour dicter" }, now: 5000 },
    { type: "legacyShow", payload: "idle", now: 5000 },
  ]);
  assert.equal(cancelled.phase, "idle");
  assert.equal(legacyPhase("idle"), "idle");
});
