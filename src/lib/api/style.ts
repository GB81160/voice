import { commands } from "@/bindings";
import { unwrap } from "./invoke";
import type { CleanupLevel, StyleFamilyId, Tone } from "./types";

/** Toutes les familles (ton et apps) et le niveau de nettoyage. */
export const styleGet = () => unwrap("style_get", commands.styleGet());

export const styleSetFamilyTone = (family: StyleFamilyId, tone: Tone) =>
  unwrap("style_set_family_tone", commands.styleSetFamilyTone(family, tone));

/** Remplace les exécutables d'une famille ; une app listée ici quitte son ancienne famille. */
export const styleSetFamilyApps = (family: StyleFamilyId, exes: string[]) =>
  unwrap("style_set_family_apps", commands.styleSetFamilyApps(family, exes));

export const styleSetCleanupLevel = (level: CleanupLevel) =>
  unwrap("style_set_cleanup_level", commands.styleSetCleanupLevel(level));
