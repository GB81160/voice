/**
 * Noms de touches pour capturer un raccourci depuis les événements clavier de
 * la fenêtre, dans la syntaxe des raccourcis du back ("ctrl+super+space").
 */

/** Touches de modification : un raccourci les place avant la touche principale. */
export const MODIFIERS = ["ctrl", "shift", "alt", "super", "win"];

const NAMED_CODES: Record<string, string> = {
  ShiftLeft: "shift",
  ShiftRight: "shift",
  ControlLeft: "ctrl",
  ControlRight: "ctrl",
  AltLeft: "alt",
  AltRight: "alt",
  MetaLeft: "super",
  MetaRight: "super",
  OSLeft: "super",
  OSRight: "super",
  CapsLock: "capslock",
  Tab: "tab",
  Enter: "enter",
  Space: "space",
  Backspace: "backspace",
  Delete: "delete",
  Escape: "esc",
  ArrowUp: "up",
  ArrowDown: "down",
  ArrowLeft: "left",
  ArrowRight: "right",
  Home: "home",
  End: "end",
  PageUp: "pageup",
  PageDown: "pagedown",
  Insert: "insert",
  PrintScreen: "printscreen",
  ScrollLock: "scrolllock",
  Pause: "pause",
  ContextMenu: "menu",
  NumpadMultiply: "numpad *",
  NumpadAdd: "numpad +",
  NumpadSubtract: "numpad -",
  NumpadDecimal: "numpad .",
  NumpadDivide: "numpad /",
  NumLock: "numlock",
  Semicolon: ";",
  Equal: "=",
  Comma: ",",
  Minus: "-",
  Period: ".",
  Slash: "/",
  Backquote: "`",
  BracketLeft: "[",
  Backslash: "\\",
  BracketRight: "]",
  Quote: "'",
};

// Repli quand l'événement n'a pas de `code`.
const NAMED_KEYS: Record<string, string> = {
  Control: "ctrl",
  Alt: "alt",
  Shift: "shift",
  Meta: "win",
  OS: "win",
  CapsLock: "capslock",
  ArrowUp: "up",
  ArrowDown: "down",
  ArrowLeft: "left",
  ArrowRight: "right",
  Escape: "esc",
  " ": "space",
};

/** Nom d'une touche, d'après sa position physique (`code`) de préférence. */
export const getKeyName = (e: KeyboardEvent): string => {
  const { code, key } = e;
  if (code) {
    if (/^F\d+$/.test(code)) return code.toLowerCase();
    if (/^Key[A-Z]$/.test(code)) return code.slice(3).toLowerCase();
    if (/^Digit\d$/.test(code)) return code.slice(5);
    if (/^Numpad\d$/.test(code)) return `numpad ${code.slice(6)}`;
    // Les autres noms reprennent `code` en minuscules, sans espace.
    return NAMED_CODES[code] ?? code.toLowerCase();
  }
  if (key) return NAMED_KEYS[key] ?? key.toLowerCase();
  return `unknown-${e.keyCode || e.which || 0}`;
};

/** "left shift" → "shift" : le côté d'une touche ne compte pas. */
export const normalizeKey = (key: string): string => {
  const parts = key.split(" ");
  return parts.length === 2 && (parts[0] === "left" || parts[0] === "right")
    ? parts[1]
    : key;
};
