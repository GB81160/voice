import { commands } from "@/bindings";
import { unwrap } from "./invoke";

/** Tous les mots et corrections du dictionnaire, du plus ancien au plus récent. */
export const dictionaryList = () => unwrap("dictionary_list", commands.dictionaryList());

/** Ajoute un mot, ou une correction quand `replacementOf` nomme la forme fautive. */
export const dictionaryAdd = (word: string, replacementOf: string | null = null) =>
  unwrap("dictionary_add", commands.dictionaryAdd(word, replacementOf));

export const dictionaryUpdate = (id: number, word: string, replacementOf: string | null) =>
  unwrap("dictionary_update", commands.dictionaryUpdate(id, word, replacementOf));

export const dictionarySetStarred = (id: number, starred: boolean) =>
  unwrap("dictionary_set_starred", commands.dictionarySetStarred(id, starred));

export const dictionaryDelete = (ids: number[]) => unwrap("dictionary_delete", commands.dictionaryDelete(ids));

/** Importe un fichier CSV `mot;forme entendue` ; dit ce qui a été ajouté ou ignoré. */
export const dictionaryImportCsv = (path: string) =>
  unwrap("dictionary_import_csv", commands.dictionaryImportCsv(path));

export const dictionaryExportCsv = (path: string) =>
  unwrap("dictionary_export_csv", commands.dictionaryExportCsv(path));
