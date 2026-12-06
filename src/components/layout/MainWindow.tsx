import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { EVENTS, parseNavigate } from "@/lib/api/events";
import { DictionaryScreen } from "@/screens/DictionaryScreen";
import { HistoryScreen } from "@/screens/HistoryScreen";
import { HomeScreen } from "@/screens/HomeScreen";
import { ModelsScreen } from "@/screens/ModelsScreen";
import { NotesScreen } from "@/screens/NotesScreen";
import { SnippetsScreen } from "@/screens/SnippetsScreen";
import { StyleScreen } from "@/screens/StyleScreen";
import { useMeetingLive } from "@/features/meetings/liveStore";
import { MeetingsScreen } from "@/features/meetings/MeetingsScreen";
import { SettingsDialog } from "@/features/settings/SettingsDialog";
import { ErrorBoundary } from "../ErrorBoundary";
import { AppNavContext, type AppNav } from "./AppNav";
import { MicAccessNotice } from "./MicAccessNotice";
import { DEFAULT_SCREEN, type ScreenId, type SettingsTab } from "./navigation";
import { Sidebar } from "./Sidebar";

const SCREENS: Record<ScreenId, React.FC> = {
  home: HomeScreen,
  history: HistoryScreen,
  dictionary: DictionaryScreen,
  snippets: SnippetsScreen,
  style: StyleScreen,
  notes: NotesScreen,
  meetings: MeetingsScreen,
  models: ModelsScreen,
};

/** Navigation latérale à gauche, un écran à la fois à droite. */
export const MainWindow: React.FC<{ onReplayOnboarding: () => void; initialScreen?: ScreenId }> = ({
  onReplayOnboarding,
  initialScreen = DEFAULT_SCREEN,
}) => {
  const [screen, setScreen] = useState<ScreenId>(initialScreen);
  const [settings, setSettings] = useState<{ open: boolean; tab: SettingsTab }>({ open: false, tab: "general" });
  const main = useRef<HTMLElement>(null);

  // Un nouvel écran commence en haut, et le focus s'y place pour qui navigue au clavier.
  useLayoutEffect(() => {
    main.current?.scrollTo({ top: 0 });
  }, [screen]);

  const nav = useMemo<AppNav>(
    () => ({
      go: (id) => {
        setScreen(id);
        requestAnimationFrame(() => main.current?.focus({ preventScroll: true }));
      },
      openSettings: (tab = "general") => setSettings({ open: true, tab }),
      replayOnboarding: () => {
        setSettings((s) => ({ ...s, open: false }));
        onReplayOnboarding();
      },
    }),
    [onReplayOnboarding],
  );

  // Les alertes et la transcription d'une réunion restent gardées pendant qu'un autre écran est affiché.
  useEffect(() => useMeetingLive.getState().initialize(), []);

  // « Notes » et « Réglages » du menu de la zone de notification ouvrent la fenêtre, puis disent où aller.
  useEffect(() => {
    const off = listen(EVENTS.navigate, (event) => {
      const target = parseNavigate(event.payload);
      if (target === "notes") {
        setSettings((s) => ({ ...s, open: false }));
        nav.go("notes");
      } else if (target === "settings") {
        nav.openSettings();
      }
    });
    return () => {
      void off.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, [nav]);

  const Screen = SCREENS[screen];
  // Les notes occupent toute la hauteur de la fenêtre ; les autres écrans défilent.
  const fill = screen === "notes";

  return (
    <AppNavContext.Provider value={nav}>
      <div className="flex h-screen select-none bg-canvas text-ink">
        <Sidebar
          active={screen}
          onSelect={nav.go}
          onOpenSettings={() => nav.openSettings()}
          settingsOpen={settings.open}
        />
        <main ref={main} tabIndex={-1} className="min-w-0 flex-1 overflow-y-auto focus:outline-none">
          <div
            className={`mx-auto flex w-full max-w-[1040px] flex-col gap-u5 px-[34px] py-u7 ${fill ? "h-full" : ""}`}
          >
            <MicAccessNotice />
            <ErrorBoundary key={screen} context={screen}>
              <Screen />
            </ErrorBoundary>
          </div>
        </main>
      </div>
      <SettingsDialog
        open={settings.open}
        tab={settings.tab}
        onTab={(tab) => setSettings({ open: true, tab })}
        onClose={() => setSettings((s) => ({ ...s, open: false }))}
      />
    </AppNavContext.Provider>
  );
};
