import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import type { ActiveMeeting, MeetingDevice, MeetingInfo, MeetingSegment } from "@/lib/api/meetings";
import {
  alertTone,
  alertsForStart,
  applyAlert,
  defaultDeviceId,
  deviceArg,
  exportFileName,
  findSegmentIndexAt,
  formatClock,
  formatDuration,
  mergeSegments,
  resolveAlerts,
  seekSeconds,
  summaryTone,
  titleArg,
  withSummaryState,
  type LiveAlert,
} from "./logic";

test("l'horodatage suit le format de la transcription", () => {
  assert.equal(formatClock(0), "00:00");
  assert.equal(formatClock(4_999), "00:04");
  assert.equal(formatClock(245_000), "04:05");
  assert.equal(formatClock(3_723_000), "1:02:03");
  assert.equal(formatClock(-5), "00:00");
  assert.equal(formatClock(Number.NaN), "00:00");
});

test("la durée se lit en secondes, minutes ou heures", () => {
  assert.equal(formatDuration(0), "0 s");
  assert.equal(formatDuration(45_000), "45 s");
  assert.equal(formatDuration(12 * 60_000 + 10_000), "12 min");
  assert.equal(formatDuration(65 * 60_000), "1 h 05 min");
  assert.equal(formatDuration(2 * 3_600_000), "2 h");
  assert.equal(formatDuration(59 * 60_000 + 40_000), "1 h");
});

const seg = (id: number, startMs: number, endMs: number, text = `phrase ${id}`): MeetingSegment => ({ id, startMs, endMs, text });

test("la phrase lue est celle qui contient le temps de lecture", () => {
  // Les phrases suivent les pauses, sans recouvrement.
  const list = [seg(1, 0, 4_000), seg(2, 4_000, 9_000), seg(3, 12_000, 18_500), seg(4, 19_000, 25_000)];
  assert.equal(findSegmentIndexAt(list, 0), 0);
  assert.equal(findSegmentIndexAt(list, 3_999), 0);
  assert.equal(findSegmentIndexAt(list, 4_000), 1);
  // Silence entre deux phrases : rien n'est surligné.
  assert.equal(findSegmentIndexAt(list, 10_000), -1);
  assert.equal(findSegmentIndexAt(list, 18_700), -1);
  assert.equal(findSegmentIndexAt(list, 19_500), 3);
  assert.equal(findSegmentIndexAt(list, 25_000), -1);
  assert.equal(findSegmentIndexAt([], 1_000), -1);
  assert.equal(findSegmentIndexAt(list, -1), -1);
});

test("un clic sur une phrase lit l'audio depuis son début", () => {
  assert.equal(seekSeconds(seg(1, 83_500, 90_000)), 83.5);
  assert.equal(seekSeconds(seg(1, -20, 90_000)), 0);
});

test("les segments reçus en direct restent dans l'ordre, sans doublon", () => {
  const merged = mergeSegments([seg(2, 30_000, 40_000), seg(1, 0, 10_000)], [seg(3, 60_000, 70_000), seg(2, 30_000, 41_000, "corrigé")]);
  assert.deepEqual(merged.map((s) => s.id), [1, 2, 3]);
  assert.equal(merged[1].text, "corrigé");
});

const device = (id: string, isDefault = false): MeetingDevice => ({ id, name: `Périphérique ${id}`, isDefault });

test("le périphérique par défaut de Windows est présélectionné et transmis comme défaut", () => {
  const list = [device("a"), device("b", true)];
  assert.equal(defaultDeviceId(list), "b");
  assert.equal(defaultDeviceId([device("a"), device("c")]), "a");
  assert.equal(defaultDeviceId([]), "");
  assert.equal(deviceArg("b", list), null);
  assert.equal(deviceArg("a", list), "a");
  assert.equal(deviceArg("", list), null);
  assert.equal(deviceArg("disparu", list), null);
  assert.equal(titleArg("  "), null);
  assert.equal(titleArg(" Point client "), "Point client");
});

test("le nom du fichier exporté est accepté par Windows", () => {
  assert.equal(exportFileName("Point client : 04/12", "reunion"), "Point client 04 12.md");
  assert.equal(exportFileName('  <"?*>  ', "reunion"), "reunion.md");
  assert.equal(exportFileName("Bilan.", "reunion"), "Bilan.md");
  assert.equal(exportFileName("x".repeat(200), "reunion").length, 83);
});

test("une alerte par type, le périphérique revenu remplace le périphérique perdu", () => {
  let alerts: LiveAlert[] = [];
  alerts = applyAlert(alerts, { meetingId: 1, kind: "micSilent", message: "a" });
  alerts = applyAlert(alerts, { meetingId: 1, kind: "micSilent", message: "b" });
  assert.deepEqual(alerts, [{ kind: "micSilent", message: "b" }]);
  alerts = applyAlert(alerts, { meetingId: 1, kind: "deviceLost", message: "" });
  assert.deepEqual(alerts.map((a) => a.kind), ["deviceLost", "micSilent"]);
  alerts = applyAlert(alerts, { meetingId: 1, kind: "deviceBack", message: "" });
  assert.deepEqual(alerts.map((a) => a.kind), ["deviceBack", "micSilent"]);
  assert.equal(alertTone("deviceLost"), "danger");
  assert.equal(alertTone("deviceBack"), "success");
  assert.equal(alertTone("systemSilent"), "warning");
  assert.equal(alertTone("transcriptionGap"), "warning");
  alerts = applyAlert(alerts, { meetingId: 1, kind: "transcriptionGap", message: "" });
  assert.deepEqual(alerts.map((a) => a.kind), ["transcriptionGap", "deviceBack", "micSilent"]);
});

test("au démarrage, les alertes déjà reçues pour cette réunion restent", () => {
  const lost: LiveAlert[] = [{ kind: "deviceLost", message: "Son du PC introuvable." }];
  assert.deepEqual(alertsForStart(lost, 7, 7), lost);
  assert.deepEqual(alertsForStart(lost, 6, 7), []);
  assert.deepEqual(alertsForStart(lost, null, 7), []);
});

const status = (micSilentMs: number, systemSilentMs: number): ActiveMeeting => ({
  id: 1,
  elapsedMs: 60_000,
  micLevel: 0.2,
  systemLevel: 0.2,
  micSilentMs,
  systemSilentMs,
  pendingBlocks: 0,
  micOk: true,
  systemOk: true,
});

test("l'alerte de flux muet disparaît quand le son revient", () => {
  const alerts: LiveAlert[] = [
    { kind: "micSilent", message: "" },
    { kind: "systemSilent", message: "" },
  ];
  assert.deepEqual(resolveAlerts(alerts, status(0, 25_000)).map((a) => a.kind), ["systemSilent"]);
  assert.deepEqual(resolveAlerts(alerts, status(0, 0)), []);
  // Rien ne change : même tableau, pas de rendu inutile.
  assert.equal(resolveAlerts(alerts, status(21_000, 22_000)), alerts);
});

const meeting = (id: number): MeetingInfo => ({
  id,
  title: `Réunion ${id}`,
  startedAt: 0,
  durationMs: 1_000,
  active: false,
  hasAudio: true,
  audioPath: null,
  summaryState: "none",
  segmentCount: 0,
});

test("l'état du résumé se met à jour dans la liste et se lit en un badge", () => {
  const list = withSummaryState([meeting(1), meeting(2)], 2, "pending");
  assert.deepEqual(list.map((m) => m.summaryState), ["none", "pending"]);
  assert.equal(summaryTone("ready"), "success");
  assert.equal(summaryTone("failed"), "danger");
  assert.equal(summaryTone("pending"), "accent");
  assert.equal(summaryTone("none"), "neutral");
});
