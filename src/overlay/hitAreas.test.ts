import assert from "node:assert/strict";
import { test } from "@/lib/testing";
import { hitAreasOf, sameAreas } from "./hitAreas";

test("les zones cliquables sont arrondies vers l'extérieur, les vides ignorées", () => {
  const areas = hitAreasOf([
    { x: 26.4, y: 73.5, width: 247.2, height: 44 },
    { x: 0, y: 0, width: 0, height: 0 },
  ]);
  assert.deepEqual(areas, [{ x: 26, y: 73, width: 248, height: 45 }]);
  assert.equal(sameAreas(areas, [{ x: 26, y: 73, width: 248, height: 45 }]), true);
  assert.equal(sameAreas(areas, []), false);
});
