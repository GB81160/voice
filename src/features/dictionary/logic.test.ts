import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import type { DictionaryEntry } from "@/lib/api/types";
import { draftToArgs, validateDictionaryDraft } from "./logic";

const entry = (id: number, word: string, replacementOf: string | null = null): DictionaryEntry => ({
  id,
  word,
  replacementOf,
  starred: false,
  autoLearned: false,
  createdAt: 0,
});
const list = [entry(1, "Kalidoc"), entry(2, "Nuvelia", "nu vélia")];

test("un mot vide ou une correction sans forme entendue est refusé", () => {
  assert.equal(validateDictionaryDraft({ word: " ", isCorrection: false, heard: "" }, list), "wordEmpty");
  assert.equal(validateDictionaryDraft({ word: "Rodez", isCorrection: true, heard: "" }, list), "heardEmpty");
  assert.equal(validateDictionaryDraft({ word: "Rodez", isCorrection: true, heard: "rodez" }, list), "same");
});

test("un doublon est refusé, sauf l'entrée qu'on modifie", () => {
  assert.equal(validateDictionaryDraft({ word: "kalidoc", isCorrection: false, heard: "" }, list), "duplicate");
  assert.equal(validateDictionaryDraft({ word: "Kalidoc", isCorrection: false, heard: "" }, list, 1), null);
  assert.equal(validateDictionaryDraft({ word: "Kalidoc", isCorrection: true, heard: "ka li doc" }, list), null);
});

test("les arguments envoyés au backend sont nettoyés", () => {
  assert.deepEqual(draftToArgs({ word: " Rodez ", isCorrection: false, heard: "x" }), {
    word: "Rodez",
    replacementOf: null,
  });
  assert.deepEqual(draftToArgs({ word: "Tarn", isCorrection: true, heard: " tar " }), {
    word: "Tarn",
    replacementOf: "tar",
  });
});
