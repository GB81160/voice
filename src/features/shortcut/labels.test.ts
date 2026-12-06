import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import { keyLabel, shortcutKeys, shortcutText } from "./labels";

test("le raccourci de dictée par défaut se lit Ctrl+Win", () => {
  assert.deepEqual(shortcutKeys("ctrl+super"), ["Ctrl", "Win"]);
  assert.equal(shortcutText("ctrl+super"), "Ctrl+Win");
});

test("les touches portent leur nom français", () => {
  assert.equal(shortcutText("ctrl+shift+space"), "Ctrl+Maj+Espace");
  assert.equal(keyLabel("escape"), "Échap");
  assert.equal(keyLabel("enter"), "Entrée");
});

test("le côté de la touche est ignoré, les lettres en capitale", () => {
  assert.equal(keyLabel("shift_left"), "Maj");
  assert.equal(keyLabel("left ctrl"), "Ctrl");
  assert.equal(keyLabel("k"), "K");
  assert.equal(keyLabel("f12"), "F12");
});

test("un raccourci vide ne donne aucune touche", () => {
  assert.deepEqual(shortcutKeys(""), []);
  assert.deepEqual(shortcutKeys(undefined), []);
  assert.equal(shortcutText(null), "");
});
