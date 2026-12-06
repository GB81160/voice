import { commands } from "@/bindings";
import { unwrap } from "./invoke";
import type { EraseCategory } from "./types";

/** Efface définitivement les catégories choisies ; `dictations` remet aussi les statistiques à zéro. */
export const eraseData = (categories: EraseCategory[]) => unwrap("erase_data", commands.eraseData(categories));
