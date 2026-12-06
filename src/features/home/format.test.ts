import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import { formatCount, formatMinutes, greetingKey } from "./format";

test("Bonjour en journée, Bonsoir à partir de 18 h", () => {
  assert.equal(greetingKey(8), "morning");
  assert.equal(greetingKey(17), "morning");
  assert.equal(greetingKey(18), "evening");
  assert.equal(greetingKey(1), "evening");
});

test("les nombres et durées s'écrivent à la française", () => {
  assert.equal(formatCount(12450).replace(/\s/g, " "), "12 450");
  assert.deepEqual(formatMinutes(45), { value: "45", unit: "min" });
  assert.deepEqual(formatMinutes(120), { value: "2", unit: "h" });
  assert.deepEqual(formatMinutes(125), { value: "2 h 05", unit: null });
  assert.deepEqual(formatMinutes(-3), { value: "0", unit: "min" });
});
