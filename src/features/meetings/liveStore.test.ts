import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import type { MeetingInfo } from "@/lib/api/meetings";
import { useMeetingLive } from "./liveStore";

const info = (id: number): MeetingInfo => ({
  id,
  title: `Réunion ${id}`,
  startedAt: 0,
  durationMs: 0,
  active: true,
  hasAudio: true,
  audioPath: null,
  summaryState: "none",
  segmentCount: 0,
});

test("l'alerte reçue avant la fin du démarrage reste affichée", () => {
  const live = useMeetingLive.getState();
  live.stopped();
  // Le backend signale la source qui ne s'ouvre pas avant que meetingStart réponde.
  assert.equal(live.accept(7), true);
  useMeetingLive.setState({ alerts: [{ kind: "deviceLost", message: "Son du PC introuvable." }] });
  live.started(info(7));
  const state = useMeetingLive.getState();
  assert.equal(state.status?.id, 7);
  assert.deepEqual(state.alerts.map((a) => a.kind), ["deviceLost"]);
  // Une alerte d'une autre réunion est ignorée tant que celle-ci tourne.
  assert.equal(state.accept(8), false);
  // Une nouvelle réunion repart sans les alertes de la précédente.
  live.stopped();
  live.started(info(9));
  assert.deepEqual(useMeetingLive.getState().alerts, []);
  live.stopped();
});
