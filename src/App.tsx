import { useCallback, useEffect, useRef, useState } from "react";
import "./App.css";
import { commands } from "@/bindings";
import { MainWindow } from "./components/layout/MainWindow";
import { NoticePanel } from "./components/notices/NoticePanel";
import { OnboardingFlow, restartOnboarding } from "./onboarding/OnboardingFlow";
import { useSettingsStore } from "./stores/settingsStore";

type Phase = "checking" | "onboarding" | "ready";

function App() {
  const [phase, setPhase] = useState<Phase>("checking");
  const refreshAudioDevices = useSettingsStore((s) => s.refreshAudioDevices);
  const refreshOutputDevices = useSettingsStore((s) => s.refreshOutputDevices);
  const initialized = useRef(false);

  useEffect(() => {
    commands
      .getAppSettings()
      .then((result) =>
        setPhase(
          result.status === "ok" && result.data.onboarding_completed
            ? "ready"
            : "onboarding",
        ),
      )
      .catch((error: unknown) => {
        console.error("Failed to check onboarding status:", error);
        setPhase("onboarding");
      });
  }, []);

  // Le collage, les raccourcis et les périphériques démarrent une fois l'app configurée.
  useEffect(() => {
    if (phase !== "ready" || initialized.current) return;
    initialized.current = true;
    Promise.all([commands.initializeEnigo(), commands.initializeShortcuts()]).catch(
      (e: unknown) => console.warn("Failed to initialize:", e),
    );
    refreshAudioDevices();
    refreshOutputDevices();
  }, [phase, refreshAudioDevices, refreshOutputDevices]);

  const replay = useCallback(() => {
    restartOnboarding();
    setPhase("onboarding");
  }, []);

  if (phase === "checking") return null;

  return (
    <>
      {phase === "onboarding" ? (
        <OnboardingFlow onComplete={() => setPhase("ready")} />
      ) : (
        <MainWindow onReplayOnboarding={replay} />
      )}
      {/* Monté à côté de chaque écran : les erreurs s'affichent aussi pendant la configuration. */}
      <NoticePanel />
    </>
  );
}

export default App;
