import { SNIPPET_MAX_LENGTH } from "@/lib/api/snippets";
import type { Snippet } from "@/lib/api/types";

export interface SnippetDraft {
  trigger: string;
  expansion: string;
}

export type SnippetDraftError = "triggerEmpty" | "expansionEmpty" | "tooLong" | "duplicate";

const isWordChar = (c: string) => /[\p{L}\p{N}_-]/u.test(c);

/**
 * Le déclencheur tel que le back le compare (`voice::store::matching::match_key`) :
 * minuscules, sans accents, suites d'espaces réduites à une, ponctuation retirée aux
 * deux bouts. « Ma  Signature. » et « ma signature » sont le même déclencheur.
 */
export const triggerKey = (trigger: string): string => {
  const folded = trigger
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .toLocaleLowerCase("fr")
    .replace(/[’ʼ]/g, "'");
  const chars = [...folded];
  let start = 0;
  let end = chars.length;
  while (start < end && (!isWordChar(chars[start]) || chars[start] === "-")) start++;
  while (end > start && (!isWordChar(chars[end - 1]) || chars[end - 1] === "-")) end--;
  return chars.slice(start, end).join("").split(/\s+/).filter(Boolean).join(" ");
};

/** Un déclencheur d'un seul mot risque de se déclencher au milieu d'une phrase ordinaire. */
export const isRiskyTrigger = (trigger: string): boolean => {
  const key = triggerKey(trigger);
  return key.length > 0 && !key.includes(" ");
};

export const validateSnippetDraft = (
  draft: SnippetDraft,
  existing: readonly Snippet[],
  editingId: number | null = null,
): SnippetDraftError | null => {
  const key = triggerKey(draft.trigger);
  if (!key) return "triggerEmpty";
  if (!draft.expansion.trim()) return "expansionEmpty";
  if (draft.expansion.length > SNIPPET_MAX_LENGTH) return "tooLong";
  return existing.some((s) => s.id !== editingId && triggerKey(s.trigger) === key)
    ? "duplicate"
    : null;
};

/** Des déclencheurs tout prêts, proposés tant que la liste est vide. */
export const SNIPPET_SUGGESTIONS = ["signature", "email", "phone", "calendar"] as const;
export type SnippetSuggestion = (typeof SNIPPET_SUGGESTIONS)[number];
