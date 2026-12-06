import type { DictionaryEntry } from "@/lib/api/types";

export interface DictionaryDraft {
  word: string;
  /** Affiché quand "Corriger une faute" est activé. */
  isCorrection: boolean;
  heard: string;
}

export type DictionaryDraftError = "wordEmpty" | "heardEmpty" | "same" | "duplicate";

export const emptyDictionaryDraft = (): DictionaryDraft => ({ word: "", isCorrection: false, heard: "" });

export const draftFromEntry = (entry: DictionaryEntry): DictionaryDraft => ({
  word: entry.word,
  isCorrection: entry.replacementOf !== null,
  heard: entry.replacementOf ?? "",
});

const same = (a: string, b: string) => a.trim().toLocaleLowerCase("fr") === b.trim().toLocaleLowerCase("fr");

/** Ce qui ne va pas dans un brouillon, ou null s'il peut être enregistré. */
export const validateDictionaryDraft = (
  draft: DictionaryDraft,
  existing: readonly DictionaryEntry[],
  editingId: number | null = null,
): DictionaryDraftError | null => {
  if (!draft.word.trim()) return "wordEmpty";
  if (draft.isCorrection) {
    if (!draft.heard.trim()) return "heardEmpty";
    if (same(draft.heard, draft.word)) return "same";
  }
  const replacementOf = draft.isCorrection ? draft.heard.trim() : null;
  const duplicate = existing.some(
    (entry) =>
      entry.id !== editingId &&
      same(entry.word, draft.word) &&
      (entry.replacementOf ?? "").toLocaleLowerCase("fr") === (replacementOf ?? "").toLocaleLowerCase("fr"),
  );
  return duplicate ? "duplicate" : null;
};

/** Les arguments de dictionary_add / dictionary_update pour un brouillon valide. */
export const draftToArgs = (draft: DictionaryDraft): { word: string; replacementOf: string | null } => ({
  word: draft.word.trim(),
  replacementOf: draft.isCorrection ? draft.heard.trim() : null,
});
