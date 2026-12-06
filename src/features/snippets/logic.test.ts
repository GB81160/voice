import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import type { Snippet } from "@/lib/api/types";
import { isRiskyTrigger, triggerKey, validateSnippetDraft } from "./logic";

const list: Snippet[] = [{ id: 1, trigger: "mon adresse", expansion: "12 rue des Lilas", createdAt: 0 }];

test("un extrait demande un déclencheur et un texte", () => {
  assert.equal(validateSnippetDraft({ trigger: "", expansion: "x" }, list), "triggerEmpty");
  assert.equal(validateSnippetDraft({ trigger: "signature", expansion: "  " }, list), "expansionEmpty");
  assert.equal(validateSnippetDraft({ trigger: "signature", expansion: "Camille" }, list), null);
});

test("4 000 caractères au plus, et pas deux fois le même déclencheur", () => {
  assert.equal(validateSnippetDraft({ trigger: "long", expansion: "a".repeat(4001) }, list), "tooLong");
  assert.equal(validateSnippetDraft({ trigger: "Mon adresse ", expansion: "x" }, list), "duplicate");
  assert.equal(validateSnippetDraft({ trigger: "mon adresse", expansion: "x" }, list, 1), null);
});

test("le doublon se compare comme dans le moteur : accents, ponctuation et espaces ignorés", () => {
  assert.equal(triggerKey("  Ma   Signaturé. "), "ma signature");
  assert.equal(triggerKey("«adresse»"), "adresse");
  assert.equal(triggerKey("..."), "");
  assert.equal(validateSnippetDraft({ trigger: "Mon Adrèsse !", expansion: "x" }, list), "duplicate");
  assert.equal(validateSnippetDraft({ trigger: " ?! ", expansion: "x" }, list), "triggerEmpty");
});

test("un déclencheur d'un seul mot est signalé comme risqué", () => {
  assert.equal(isRiskyTrigger("signature"), true);
  assert.equal(isRiskyTrigger("ma signature"), false);
  assert.equal(isRiskyTrigger(""), false);
});
