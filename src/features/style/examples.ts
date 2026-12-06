import type { CleanupLevel, StyleFamilyId, Tone } from "@/lib/api/types";

/**
 * Des exemples écrits pour Voice. Le ton ne change que les majuscules et la ponctuation :
 * les mots restent ceux dictés (PRD : pas de reformulation). `[[…]]` marque ce que
 * le ton ajoute, surligné sur les cartes.
 */
export const TONE_EXAMPLES: Record<StyleFamilyId, Record<Tone, string>> = {
  email: {
    formal:
      "[[B]]onjour [[C]]laire[[,]] je te confirme le rendez-vous de jeudi à 10 h[[.]] [[P]]eux-tu m'envoyer l'ordre du jour[[ ?]] [[M]]erci[[.]]",
    neutral:
      "[[B]]onjour [[C]]laire, je te confirme le rendez-vous de jeudi à 10 h. [[P]]eux-tu m'envoyer l'ordre du jour[[ ?]] [[M]]erci",
    casual:
      "bonjour claire je te confirme le rendez-vous de jeudi à 10 h, peux-tu m'envoyer l'ordre du jour ? merci",
  },
  chat: {
    formal: "[[O]]n se retrouve à midi devant le café[[.]] [[Ç]]a te va[[ ?]]",
    neutral: "[[O]]n se retrouve à midi devant le café, ça te va[[ ?]]",
    casual: "on se retrouve à midi devant le café ça te va",
  },
  documents: {
    formal:
      "[[L]]a réunion a permis de valider le budget[[.]] [[I]]l reste à fixer la date de lancement[[.]]",
    neutral: "[[L]]a réunion a permis de valider le budget, il reste à fixer la date de lancement[[.]]",
    casual: "la réunion a permis de valider le budget, il reste à fixer la date de lancement",
  },
  code: {
    formal: "[[C]]orrige le calcul de la [[TVA]] sur les factures en euros[[.]]",
    neutral: "[[C]]orrige le calcul de la [[TVA]] sur les factures en euros",
    casual: "corrige le calcul de la tva sur les factures en euros",
  },
  other: {
    formal: "[[P]]enser à rappeler le plombier demain matin[[.]]",
    neutral: "[[P]]enser à rappeler le plombier demain matin",
    casual: "penser à rappeler le plombier demain matin",
  },
};

/** Ce qui a été dit, identique pour chaque niveau de nettoyage. */
export const CLEANUP_SPOKEN =
  "euh donc on se voit mardi non plutôt mercredi à quinze heures quinze heures pour faire le point";

/** Le texte collé à chaque niveau ; `[[…]]` marque ce que le nettoyage a changé. */
export const CLEANUP_RESULTS: Record<CleanupLevel, string> = {
  none: "euh donc on se voit mardi non plutôt mercredi à quinze heures quinze heures pour faire le point",
  light:
    "[[D]]onc on se voit mardi[[,]] non[[,]] plutôt mercredi à [[15 h]][[,]] [[15 h]] pour faire le point[[.]]",
  medium: "[[D]]onc on se voit [[mercredi à 15 h]] pour faire le point[[.]]",
};

export interface MarkedPart {
  text: string;
  marked: boolean;
}

/** Découpe "a [[b]] c" en parties simples et marquées ; les marques non fermées restent simples. */
export const parseMarked = (source: string): MarkedPart[] => {
  const parts: MarkedPart[] = [];
  const pattern = /\[\[(.+?)\]\]/g;
  let from = 0;
  for (const match of source.matchAll(pattern)) {
    const at = match.index ?? 0;
    if (at > from) parts.push({ text: source.slice(from, at), marked: false });
    parts.push({ text: match[1], marked: true });
    from = at + match[0].length;
  }
  if (from < source.length) parts.push({ text: source.slice(from), marked: false });
  return parts;
};

/** L'exemple sans ses marques. */
export const plainText = (source: string): string =>
  parseMarked(source)
    .map((part) => part.text)
    .join("");
