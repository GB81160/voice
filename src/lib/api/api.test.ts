import assert from "node:assert/strict";
import type { Result } from "@/bindings";
import { test } from "@/lib/testing";
import { parseNavigate, parseOverlayState } from "./events";
import { ApiError, errorDetail, isMissingCommand, toDate, unwrap } from "./invoke";

test("une commande absente du backend est reconnue", () => {
  assert.equal(isMissingCommand("Command dictionary_list not found"), true);
  assert.equal(isMissingCommand("database is locked"), false);
});

test("un résultat en erreur garde le message du backend, tel quel", async () => {
  const ok: Promise<Result<number, string>> = Promise.resolve({ status: "ok", data: 3 });
  assert.equal(await unwrap("x", ok), 3);
  const failed: Promise<Result<number, string>> = Promise.resolve({ status: "error", error: "Ce mot existe déjà." });
  await assert.rejects(unwrap("dictionary_add", failed), (e: unknown) => {
    assert.ok(e instanceof ApiError);
    assert.equal(e.message, "Ce mot existe déjà.");
    assert.equal(e.command, "dictionary_add");
    assert.equal(errorDetail(e), "Ce mot existe déjà.");
    return true;
  });
  assert.equal(errorDetail(new ApiError("dictation_start", "Command dictation_start not found")), undefined);
  assert.equal(errorDetail(new Error("autre")), undefined);
});

test("les dates du backend se lisent en millisecondes, et encore en secondes ou ISO", () => {
  const iso = "2026-12-03T09:30:00.000Z";
  const ms = Date.parse(iso);
  assert.equal(toDate(ms).getTime(), ms);
  assert.equal(toDate(ms / 1000).getTime(), ms);
  assert.equal(toDate(iso).getTime(), ms);
  assert.equal(toDate("n'importe quoi").getTime(), 0);
});

test("l'état de la barre accepte un objet ou un simple mot", () => {
  assert.deepEqual(parseOverlayState("recording"), { state: "recording", message: null, commandMode: false });
  assert.deepEqual(parseOverlayState({ state: "error", message: "Micro introuvable", commandMode: false }), {
    state: "error",
    message: "Micro introuvable",
    commandMode: false,
  });
  assert.deepEqual(parseOverlayState({ state: "recording", message: null, commandMode: true }), {
    state: "recording",
    message: null,
    commandMode: true,
  });
  assert.equal(parseOverlayState({ state: "dancing" }), null);
  assert.equal(parseOverlayState(42), null);
});

test("le menu de la zone de notification ouvre Notes ou les réglages", () => {
  assert.equal(parseNavigate("notes"), "notes");
  assert.equal(parseNavigate("settings"), "settings");
  assert.equal(parseNavigate("models"), null);
  assert.equal(parseNavigate({ to: "notes" }), null);
});
