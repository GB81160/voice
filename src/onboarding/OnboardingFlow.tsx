import React, { useState } from "react";
import { commands } from "@/bindings";
import { useSettings } from "@/hooks/useSettings";
import { isStep, nextStep, previousStep, type Step } from "./steps";
import { DoneStep, MicrophoneStep, ModelsStep, ShortcutStep, TryStep, WelcomeStep } from "./screens";

const STORAGE_KEY = "voice.onboarding.step";

const loadStep = (): Step => {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    return isStep(saved) ? saved : "welcome";
  } catch {
    return "welcome";
  }
};

const saveStep = (step: Step | null) => {
  try {
    if (step) localStorage.setItem(STORAGE_KEY, step);
    else localStorage.removeItem(STORAGE_KEY);
  } catch {
    // Sans stockage, une relance repart du début, rien de plus grave.
  }
};

/** Réaffiche le parcours depuis sa première étape (Aide, Réglages > Système). */
export const restartOnboarding = () => saveStep("welcome");

/**
 * Premier lancement. La progression est gardée : une relance reprend là où elle s'était arrêtée.
 * Le raccourci garde l'activation par défaut du back (bascule : Ctrl+Win
 * démarre, Ctrl+Win de nouveau arrête).
 */
export const OnboardingFlow: React.FC<{ onComplete: () => void }> = ({ onComplete }) => {
  const { updateSetting } = useSettings();
  const [step, setStep] = useState<Step>(loadStep);

  const go = (to: Step | null) => {
    if (!to) return;
    saveStep(to);
    setStep(to);
  };
  const next = () => go(nextStep(step));
  const back = () => go(previousStep(step));

  const finish = async (atLogin: boolean) => {
    await updateSetting("autostart_enabled", atLogin);
    await commands.completeOnboarding();
    saveStep(null);
    onComplete();
  };

  switch (step) {
    case "welcome":
      return <WelcomeStep onNext={next} />;
    case "microphone":
      return <MicrophoneStep onNext={next} onBack={back} />;
    case "models":
      return <ModelsStep onNext={next} onBack={back} />;
    case "shortcut":
      return <ShortcutStep onNext={next} onBack={back} />;
    case "try":
      return <TryStep onNext={next} onBack={back} />;
    case "done":
      return <DoneStep onFinish={finish} onBack={back} />;
  }
};
