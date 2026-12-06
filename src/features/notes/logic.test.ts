import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import type { Note } from "@/lib/api/types";
import { previewFromBody, sortNotes, titleFromBody, upsertNote } from "./logic";

test("le titre est la première ligne, sans les marques Markdown", () => {
  assert.equal(titleFromBody("\n# Idées pour **Kalidoc**\nla suite"), "Idées pour Kalidoc");
  assert.equal(titleFromBody("- [ ] acheter du pain"), "acheter du pain");
  assert.equal(titleFromBody("   "), "");
  assert.equal(previewFromBody("# Titre\n\n> une *citation*"), "une citation");
});

const note = (id: number, iso: string): Note => ({ id, title: "", body: "", updatedAt: Date.parse(iso) });

test("les notes récentes d'abord, une note enregistrée remonte", () => {
  const list = sortNotes([note(1, "2026-12-01T10:00:00Z"), note(2, "2026-12-03T10:00:00Z")]);
  assert.deepEqual(list.map((n) => n.id), [2, 1]);
  const next = upsertNote(list, note(1, "2026-12-03T11:00:00Z"));
  assert.deepEqual(next.map((n) => n.id), [1, 2]);
});
