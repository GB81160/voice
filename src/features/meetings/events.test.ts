import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import { parseMeetingAlert, parseMeetingSegmentEvent, parseMeetingStatus, parseMeetingSummary } from "@/lib/api/events";

test("l'état de la réunion se lit, niveaux bornés entre 0 et 1", () => {
  assert.deepEqual(parseMeetingStatus({ active: null }), { active: null });
  assert.deepEqual(
    parseMeetingStatus({
      active: { id: 3, elapsedMs: 61_000, micLevel: 1.7, systemLevel: -0.2, micSilentMs: 0, systemSilentMs: 21_000, pendingBlocks: 2 },
    }),
    {
      active: {
        id: 3,
        elapsedMs: 61_000,
        micLevel: 1,
        systemLevel: 0,
        micSilentMs: 0,
        systemSilentMs: 21_000,
        pendingBlocks: 2,
        micOk: true,
        systemOk: true,
      },
    },
  );
  // Une source qui ne s'ouvre pas est signalée ; absente (anciens bindings), elle compte comme captée.
  const down = parseMeetingStatus({ active: { id: 3, micOk: true, systemOk: false } })?.active;
  assert.equal(down?.micOk, true);
  assert.equal(down?.systemOk, false);
  // Champs manquants : zéro plutôt qu'un écran cassé.
  assert.deepEqual(parseMeetingStatus({ active: { id: 3 } })?.active?.pendingBlocks, 0);
  assert.equal(parseMeetingStatus({ active: { elapsedMs: 3 } }), null);
  assert.equal(parseMeetingStatus({}), null);
  assert.equal(parseMeetingStatus("recording"), null);
});

test("un segment reçu en direct porte sa réunion, son temps et son texte", () => {
  assert.deepEqual(parseMeetingSegmentEvent({ meetingId: 3, segment: { id: 9, startMs: 30_000, endMs: 34_000, text: "Bonjour" } }), {
    meetingId: 3,
    segment: { id: 9, startMs: 30_000, endMs: 34_000, text: "Bonjour" },
  });
  // Une fin absente ou avant le début vaut le début.
  assert.equal(parseMeetingSegmentEvent({ meetingId: 3, segment: { id: 9, startMs: 30_000, text: "" } })?.segment.endMs, 30_000);
  assert.equal(parseMeetingSegmentEvent({ meetingId: 3, segment: { id: 9, startMs: 30_000, text: 4 } }), null);
  assert.equal(parseMeetingSegmentEvent({ segment: { id: 9, startMs: 0, endMs: 1, text: "x" } }), null);
});

test("seules les alertes connues sont gardées", () => {
  assert.deepEqual(parseMeetingAlert({ meetingId: 1, kind: "deviceLost", message: "Casque débranché." }), {
    meetingId: 1,
    kind: "deviceLost",
    message: "Casque débranché.",
  });
  assert.equal(parseMeetingAlert({ meetingId: 1, kind: "micSilent" })?.message, "");
  assert.equal(parseMeetingAlert({ meetingId: 1, kind: "explosion", message: "" }), null);
  // Un passage non transcrit : son audio reste dans l'enregistrement.
  assert.deepEqual(parseMeetingAlert({ meetingId: 1, kind: "transcriptionGap", message: "Passage de 00:42 à 01:10." }), {
    meetingId: 1,
    kind: "transcriptionGap",
    message: "Passage de 00:42 à 01:10.",
  });
  // La reprise nomme l'appareil dans le message du backend.
  assert.equal(parseMeetingAlert({ meetingId: 1, kind: "deviceBack", message: "Capture reprise sur Haut-parleurs." })?.message, "Capture reprise sur Haut-parleurs.");
  assert.equal(parseMeetingAlert(null), null);
});

test("l'état du résumé se lit en un mot connu", () => {
  assert.deepEqual(parseMeetingSummary({ meetingId: 2, state: "pending" }), { meetingId: 2, state: "pending" });
  assert.deepEqual(parseMeetingSummary({ meetingId: 2, state: "ready" }), { meetingId: 2, state: "ready" });
  assert.equal(parseMeetingSummary({ meetingId: 2, state: "Ready" }), null);
  assert.equal(parseMeetingSummary({ state: "ready" }), null);
});
