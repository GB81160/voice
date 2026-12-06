import { toDate } from "@/lib/api/invoke";
import type { Note } from "@/lib/api/types";

/** La première ligne non vide, sans ses marques de titre Markdown. */
export const titleFromBody = (body: string): string => {
  const line = body.split(/\r?\n/).find((l) => l.trim()) ?? "";
  return line
    .replace(/^\s*#{1,6}\s+/, "")
    .replace(/^\s*[-*+]\s+(\[[ xX]\]\s+)?/, "")
    .replace(/[*_`~]/g, "")
    .trim();
};

/** La ligne sous le titre dans la liste : le texte non vide suivant. */
export const previewFromBody = (body: string): string => {
  const lines = body.split(/\r?\n/).filter((l) => l.trim());
  return (lines[1] ?? "")
    .replace(/^\s*#{1,6}\s+/, "")
    .replace(/^\s*(?:[-*+]|\d+[.)])\s+(?:\[[ xX]\]\s+)?/, "")
    .replace(/[*_`~>#]/g, "")
    .trim();
};

/** Les notes, la plus récemment modifiée en premier. */
export const sortNotes = (notes: readonly Note[]): Note[] =>
  [...notes].sort((a, b) => toDate(b.updatedAt).getTime() - toDate(a.updatedAt).getTime() || b.id - a.id);

/** Remplace une note enregistrée dans la liste (ou l'ajoute) et garde l'ordre. */
export const upsertNote = (notes: readonly Note[], note: Note): Note[] =>
  sortNotes([note, ...notes.filter((n) => n.id !== note.id)]);

/** L'état d'enregistrement affiché à côté de l'éditeur. */
export type SaveStatus = "idle" | "pending" | "saving" | "saved" | "failed";
