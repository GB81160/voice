import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import { getKeyName, normalizeKey } from "./keyboard";

const keyboardEvent = (value: { code?: string; key?: string }): KeyboardEvent =>
  value as KeyboardEvent;

test("les touches composées gardent un nom compact", () => {
  for (const [code, name] of [
    ["ScrollLock", "scrolllock"],
    ["CapsLock", "capslock"],
    ["NumLock", "numlock"],
    ["PageUp", "pageup"],
    ["PageDown", "pagedown"],
    ["PrintScreen", "printscreen"],
  ] as const) {
    assert.equal(getKeyName(keyboardEvent({ code })), name);
  }
  assert.equal(getKeyName(keyboardEvent({ code: "AudioVolumeUp" })), "audiovolumeup");
});

test("lettres, chiffres et touches de fonction", () => {
  assert.equal(getKeyName(keyboardEvent({ code: "KeyK" })), "k");
  assert.equal(getKeyName(keyboardEvent({ code: "Digit7" })), "7");
  assert.equal(getKeyName(keyboardEvent({ code: "Numpad3" })), "numpad 3");
  assert.equal(getKeyName(keyboardEvent({ code: "F12" })), "f12");
});

test("la touche Windows s'appelle super", () => {
  assert.equal(getKeyName(keyboardEvent({ code: "MetaLeft" })), "super");
  assert.equal(getKeyName(keyboardEvent({ code: "ControlRight" })), "ctrl");
  assert.equal(getKeyName(keyboardEvent({ code: "AltLeft" })), "alt");
});

test("sans code, le nom vient de la touche", () => {
  assert.equal(getKeyName(keyboardEvent({ key: "CapsLock" })), "capslock");
  assert.equal(getKeyName(keyboardEvent({ key: " " })), "space");
});

test("le côté d'une touche est ignoré", () => {
  assert.equal(normalizeKey("left shift"), "shift");
  assert.equal(normalizeKey("numpad 3"), "numpad 3");
});
