import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import { STYLE_FAMILIES, TONES } from "@/lib/api/types";
import { CLEANUP_RESULTS, TONE_EXAMPLES, parseMarked, plainText } from "./examples";

const words = (text: string) =>
  plainText(text)
    .toLocaleLowerCase("fr")
    .replace(/[.,?!]/g, " ")
    .split(/\s+/)
    .filter(Boolean)
    .join(" ");

test("les marques se découpent en parties surlignées", () => {
  assert.deepEqual(parseMarked("[[B]]onjour, ça va[[ ?]]"), [
    { text: "B", marked: true },
    { text: "onjour, ça va", marked: false },
    { text: " ?", marked: true },
  ]);
  assert.deepEqual(parseMarked("rien"), [{ text: "rien", marked: false }]);
  assert.deepEqual(parseMarked("[[ouvert"), [{ text: "[[ouvert", marked: false }]);
});

test("le ton ne change jamais les mots dictés, seulement casse et ponctuation", () => {
  for (const family of STYLE_FAMILIES) {
    const reference = words(TONE_EXAMPLES[family].casual);
    for (const tone of TONES) assert.equal(words(TONE_EXAMPLES[family][tone]), reference, `${family}/${tone}`);
  }
});

test("le niveau « aucun » colle le texte tel quel", () => {
  assert.equal(parseMarked(CLEANUP_RESULTS.none).some((p) => p.marked), false);
});
