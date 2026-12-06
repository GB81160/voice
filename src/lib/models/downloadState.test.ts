import assert from "node:assert/strict";
import type { LlmModelInfo } from "@/bindings";
import { test } from "@/lib/testing";
import { defaultLlm, llmDownloadStateOf } from "./downloadState";

const llm = (id: string, over: Partial<LlmModelInfo> = {}): LlmModelInfo => ({
  id,
  name: id,
  sizeBytes: 1000,
  downloaded: false,
  downloading: false,
  partialBytes: 0,
  selected: false,
  ...over,
});

const empty = { llmDownloading: {}, llmVerifying: {}, llmProgress: {} };

test("un LLM se lit à part : à télécharger, prêt, en vérification", () => {
  assert.deepEqual(llmDownloadStateOf({ ...empty, llmModels: [llm("a")] }, "a"), { state: "none" });
  assert.deepEqual(llmDownloadStateOf({ ...empty, llmModels: [llm("a", { downloaded: true })] }, "a"), { state: "ready" });
  assert.deepEqual(
    llmDownloadStateOf({ ...empty, llmModels: [llm("a")], llmVerifying: { a: true } }, "a"),
    { state: "checking" },
  );
});

test("la progression d'un LLM donne le reste et la vitesse", () => {
  const state = llmDownloadStateOf(
    {
      ...empty,
      llmModels: [llm("a", { downloading: true })],
      llmProgress: { a: { model_id: "a", downloaded: 250, total: 1000, percentage: 25, bytes_per_sec: 50 } },
    },
    "a",
  );
  assert.equal(state.state, "downloading");
  if (state.state === "downloading") {
    assert.equal(state.progress, 0.25);
    assert.equal(state.etaSeconds, 15);
  }
  assert.equal(defaultLlm([llm("x"), llm("y")])?.id, "x");
  assert.equal(defaultLlm([]), undefined);
});
