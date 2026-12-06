import { open, save } from "@tauri-apps/plugin-dialog";

/** Demande un fichier CSV à importer ; null quand la personne annule. */
export const pickCsvToImport = async (filterName: string): Promise<string | null> => {
  const path = await open({ multiple: false, directory: false, filters: [{ name: filterName, extensions: ["csv"] }] });
  return typeof path === "string" ? path : null;
};

/** Demande où enregistrer un export CSV ; null quand la personne annule. */
export const pickCsvToExport = (filterName: string, defaultPath: string): Promise<string | null> =>
  save({ defaultPath, filters: [{ name: filterName, extensions: ["csv"] }] });
