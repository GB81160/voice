import { commands } from "@/bindings";
import { unwrap } from "./invoke";

/** L'expansion la plus longue qu'accepte l'interface. */
export const SNIPPET_MAX_LENGTH = 4000;

export const snippetList = () => unwrap("snippet_list", commands.snippetList());

export const snippetAdd = (trigger: string, expansion: string) =>
  unwrap("snippet_add", commands.snippetAdd(trigger, expansion));

export const snippetUpdate = (id: number, trigger: string, expansion: string) =>
  unwrap("snippet_update", commands.snippetUpdate(id, trigger, expansion));

export const snippetDelete = (ids: number[]) => unwrap("snippet_delete", commands.snippetDelete(ids));

/** Importe un fichier CSV `declencheur;texte` ; dit ce qui a été ajouté ou ignoré. */
export const snippetImportCsv = (path: string) => unwrap("snippet_import_csv", commands.snippetImportCsv(path));

export const snippetExportCsv = (path: string) => unwrap("snippet_export_csv", commands.snippetExportCsv(path));
