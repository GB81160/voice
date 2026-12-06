import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import { displayAppName } from "./appName";

test("les programmes connus prennent leur nom courant", () => {
  assert.equal(displayAppName("notepad"), "Bloc-notes");
  assert.equal(displayAppName("olk"), "Outlook");
  assert.equal(displayAppName("MSEDGE.EXE"), "Edge");
});

test("les écrans de Windows ne sont pas nommés", () => {
  assert.equal(displayAppName("lockapp"), null);
  assert.equal(displayAppName("explorer"), null);
  assert.equal(displayAppName(""), null);
  assert.equal(displayAppName(null), null);
});

test("un programme inconnu garde son nom, avec une majuscule", () => {
  assert.equal(displayAppName("figma"), "Figma");
});
