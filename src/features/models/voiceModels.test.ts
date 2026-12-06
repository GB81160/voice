import assert from "node:assert/strict";
import type { ModelInfo } from "@/bindings";
import { test } from "@/lib/testing";
import {
  DEFAULT_MODEL,
  VOICE_MODELS,
  findVoiceModelInfo,
  formatWer,
  isVoiceModelId,
  modelCardState,
} from "./voiceModels";

const COHERE_ID = "depot/cohere-transcribe-03-2026-gguf/cohere-transcribe-03-2026-Q8_0.gguf";
const PARAKEET_ID = "depot/parakeet-tdt-0.6b-v3-gguf/parakeet-tdt-0.6b-v3-Q8_0.gguf";

const info = (patch: Partial<ModelInfo>): ModelInfo => ({
  id: COHERE_ID,
  name: "Cohere Transcribe",
  description: "",
  filename: "",
  source: "Local",
  size_mb: 2500,
  is_downloaded: false,
  is_downloading: false,
  partial_size: 0,
  accuracy_score: 0,
  speed_score: 0,
  supports_translation: false,
  is_recommended: false,
  supported_languages: ["fr"],
  supports_language_selection: false,
  is_custom: false,
  supports_streaming: false,
  supports_language_detection: false,
  ...patch,
});

const idle = { downloading: false, verifying: false, progress: 0 };
const cohere = VOICE_MODELS[0];

test("Cohere Transcribe est le modèle par défaut, le plus précis", () => {
  assert.equal(DEFAULT_MODEL.catalogId, "cohere-transcribe-03-2026");
  assert.equal(cohere.role, "accurate");
  assert.deepEqual(
    VOICE_MODELS.map((m) => m.role),
    ["accurate", "balanced", "fast"],
  );
});

test("un modèle se reconnaît à son dépôt et à son fichier Q8_0", () => {
  assert.ok(isVoiceModelId(cohere, COHERE_ID));
  assert.ok(!isVoiceModelId(cohere, PARAKEET_ID));
  assert.ok(!isVoiceModelId(cohere, "depot/cohere-transcribe-03-2026-gguf/cohere-transcribe-03-2026-Q4_K.gguf"));
  const list = [info({ id: PARAKEET_ID }), info({})];
  assert.equal(findVoiceModelInfo(cohere, list)?.id, COHERE_ID);
  assert.equal(findVoiceModelInfo(VOICE_MODELS[1], list), undefined);
});

test("état d'une carte selon le backend", () => {
  assert.equal(modelCardState(undefined, "", idle).kind, "unavailable");
  assert.equal(modelCardState(info({}), "", idle).kind, "missing");
  assert.deepEqual(
    modelCardState(info({}), "", { ...idle, downloading: true, progress: 0.4 }),
    { kind: "downloading", progress: 0.4 },
  );
  assert.equal(
    modelCardState(info({}), "", { ...idle, verifying: true }).kind,
    "checking",
  );
  assert.equal(
    modelCardState(info({ is_downloaded: true }), PARAKEET_ID, idle).kind,
    "downloaded",
  );
  assert.equal(
    modelCardState(info({ is_downloaded: true }), COHERE_ID, idle).kind,
    "active",
  );
});

test("le taux d'erreur s'écrit à la française", () => {
  assert.equal(formatWer(4.02).replace(/\s/g, " "), "4,02 %");
  assert.equal(formatWer(5.4).replace(/\s/g, " "), "5,4 %");
});
