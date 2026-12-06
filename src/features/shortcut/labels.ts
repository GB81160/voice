/**
 * Les libellés des raccourcis tels qu'imprimés sur un clavier Windows français.
 *
 * Les raccourcis arrivent du back sous la forme "ctrl+super", "escape" ou
 * "ctrl+shift+space", où `super` désigne la touche Windows.
 */

const KEY_LABELS: Record<string, string> = {
  ctrl: "Ctrl",
  control: "Ctrl",
  shift: "Maj",
  alt: "Alt",
  altgr: "Alt Gr",
  super: "Win",
  meta: "Win",
  win: "Win",
  windows: "Win",
  space: "Espace",
  escape: "Échap",
  esc: "Échap",
  enter: "Entrée",
  return: "Entrée",
  backspace: "Retour arrière",
  tab: "Tab",
  delete: "Suppr",
  insert: "Inser",
  home: "Début",
  end: "Fin",
  pageup: "Page préc.",
  pagedown: "Page suiv.",
  capslock: "Verr. maj",
  up: "Haut",
  down: "Bas",
  left: "Gauche",
  right: "Droite",
};

/** Une touche d'un raccourci : "super" → "Win", "shift_left" → "Maj", "k" → "K". */
export const keyLabel = (part: string): string => {
  const key = part
    .trim()
    .toLowerCase()
    .replace(/[_ ](left|right)$/, "")
    .replace(/^(left|right)[_ ]/, "");
  if (KEY_LABELS[key]) return KEY_LABELS[key];
  if (/^f\d{1,2}$/.test(key)) return key.toUpperCase();
  return key.length === 1 ? key.toUpperCase() : key[0].toUpperCase() + key.slice(1);
};

/** "ctrl+super" → ["Ctrl", "Win"]. */
export const shortcutKeys = (binding: string | null | undefined): string[] =>
  (binding ?? "")
    .split("+")
    .map((p) => p.trim())
    .filter(Boolean)
    .map(keyLabel);

/** "ctrl+super" → "Ctrl+Win", pour les phrases et les noms accessibles. */
export const shortcutText = (binding: string | null | undefined): string =>
  shortcutKeys(binding).join("+");
