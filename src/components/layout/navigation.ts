import {
  BookA,
  Cpu,
  History,
  House,
  NotebookPen,
  PenLine,
  TextQuote,
  Users,
  type LucideIcon,
} from "lucide-react";

/**
 * Les écrans de la fenêtre principale, dans l'ordre de la barre latérale.
 * Réglages ouvre une fenêtre modale et Aide un menu : ce ne sont pas des écrans.
 */
export const SCREEN_IDS = ["home", "history", "dictionary", "snippets", "style", "notes", "meetings", "models"] as const;
export type ScreenId = (typeof SCREEN_IDS)[number];

export interface NavItem {
  id: ScreenId;
  labelKey: string;
  icon: LucideIcon;
}

export const MAIN_NAV: readonly NavItem[] = [
  { id: "home", labelKey: "nav.home", icon: House },
  { id: "history", labelKey: "nav.history", icon: History },
  { id: "dictionary", labelKey: "nav.dictionary", icon: BookA },
  { id: "snippets", labelKey: "nav.snippets", icon: TextQuote },
  { id: "style", labelKey: "nav.style", icon: PenLine },
  { id: "notes", labelKey: "nav.notes", icon: NotebookPen },
  { id: "meetings", labelKey: "nav.meetings", icon: Users },
];

export const MODELS_NAV: NavItem = { id: "models", labelKey: "nav.models", icon: Cpu };

export const DEFAULT_SCREEN: ScreenId = "home";

/** Les onglets de la fenêtre des réglages (§2). */
export const SETTINGS_TABS = ["general", "system", "experimental", "privacy", "about"] as const;
export type SettingsTab = (typeof SETTINGS_TABS)[number];
