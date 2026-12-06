import { createContext, useContext } from "react";
import type { ScreenId, SettingsTab } from "./navigation";

/** Ce que n'importe quel écran peut demander à la fenêtre principale. */
export interface AppNav {
  go: (screen: ScreenId) => void;
  openSettings: (tab?: SettingsTab) => void;
  /** Réaffiche le parcours du premier lancement, depuis le début. */
  replayOnboarding: () => void;
}

const noop = () => undefined;

export const AppNavContext = createContext<AppNav>({
  go: noop,
  openSettings: noop,
  replayOnboarding: noop,
});

export const useAppNav = () => useContext(AppNavContext);
