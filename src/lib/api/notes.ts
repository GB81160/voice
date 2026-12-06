import { commands } from "@/bindings";
import { unwrap } from "./invoke";

/** Les notes, la plus récemment modifiée en premier, filtrées par `query` s'il est fourni. */
export const noteList = (query: string | null = null) => unwrap("note_list", commands.noteList(query));

export const noteGet = (id: number) => unwrap("note_get", commands.noteGet(id));

/** Crée une note vide et la renvoie. */
export const noteCreate = () => unwrap("note_create", commands.noteCreate());

/** Enregistre le corps Markdown ; le titre est sa première ligne. */
export const noteSave = (id: number, body: string) => unwrap("note_save", commands.noteSave(id, body));

export const noteDelete = (id: number) => unwrap("note_delete", commands.noteDelete(id));
