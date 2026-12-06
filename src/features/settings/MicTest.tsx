import React, { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { listen } from "@tauri-apps/api/event";
import { Mic, Square } from "lucide-react";
import { Button } from "@/components/ui/Button";
import { micTestStart, micTestStop } from "@/lib/api/audio";
import { EVENTS } from "@/lib/api/events";
import { ApiError } from "@/lib/api/invoke";
import { useSettings } from "@/hooks/useSettings";
import { HEARD_THRESHOLD, peakLevel } from "@/onboarding/steps";

/** Le back ferme le micro de lui-même au bout de deux minutes. */
export const MIC_TEST_MAX_MS = 2 * 60 * 1000;

/**
 * Un vumètre en direct, d'après `mic-level`, pendant le test du micro choisi,
 * et si la voix est bien entendue. Le test redémarre sur un nouveau périphérique.
 */
export const useMicMeter = (active: boolean) => {
  const { getSetting } = useSettings();
  const chosen = getSetting("selected_microphone");
  const device = chosen && chosen !== "Default" ? chosen : null;
  const [level, setLevel] = useState(0);
  const [heard, setHeard] = useState(false);
  const [problem, setProblem] = useState<"missing" | "failed" | null>(null);
  const [detail, setDetail] = useState<string | null>(null);
  const smoothed = useRef(0);

  useEffect(() => {
    if (!active) return;
    let alive = true;
    setHeard(false);
    setProblem(null);
    setDetail(null);
    const off = listen<number[]>(EVENTS.micLevel, (event) => {
      const peak = peakLevel(event.payload);
      smoothed.current = smoothed.current * 0.6 + peak * 0.4;
      setLevel(smoothed.current);
      if (peak >= HEARD_THRESHOLD) setHeard(true);
    });
    micTestStart(device).catch((e: unknown) => {
      if (!alive) return;
      const missing = e instanceof ApiError && e.missing;
      setProblem(missing ? "missing" : "failed");
      // Le message du back est déjà en français ("Micro introuvable"…).
      if (!missing && e instanceof ApiError && e.message) setDetail(e.message);
    });
    return () => {
      alive = false;
      void off.then((unlisten) => unlisten());
      void micTestStop().catch(() => undefined);
      smoothed.current = 0;
      setLevel(0);
    };
  }, [active, device]);

  return { level, heard, problem, detail };
};

/** Dix segments allumés selon le niveau ; le texte le dit pour les lecteurs d'écran. */
export const LevelMeter: React.FC<{ level: number; label: string }> = ({ level, label }) => {
  const lit = Math.round(Math.min(1, level * 1.6) * 10);
  return (
    <div role="meter" aria-label={label} aria-valuemin={0} aria-valuemax={10} aria-valuenow={lit} className="flex gap-[4px]">
      {Array.from({ length: 10 }, (_, i) => (
        <span key={i} className={`h-[10px] flex-1 rounded-full ${i < lit ? "bg-accent" : "bg-neutral-soft"}`} />
      ))}
    </div>
  );
};

/** "Tester mon micro" dans les réglages. */
export const MicTest: React.FC = () => {
  const { t } = useTranslation();
  const [testing, setTesting] = useState(false);
  const { level, heard, problem, detail } = useMicMeter(testing);

  // Reprend la limite de deux minutes du back pour que le bouton ne reste pas allumé.
  useEffect(() => {
    if (!testing) return;
    const timer = setTimeout(() => setTesting(false), MIC_TEST_MAX_MS);
    return () => clearTimeout(timer);
  }, [testing]);
  return (
    <div className="flex flex-col gap-u3 px-u7 py-u4">
      <div className="flex items-center gap-u4">
        <Button
          small
          icon={testing ? <Square size={14} strokeWidth={1.5} aria-hidden="true" /> : <Mic size={16} strokeWidth={1.5} aria-hidden="true" />}
          onClick={() => setTesting(!testing)}
        >
          {testing ? t("settings.general.micTest.stop") : t("settings.general.micTest.start")}
        </Button>
        <div className="flex-1">
          <LevelMeter level={level} label={t("settings.general.micTest.meter")} />
        </div>
      </div>
      <p className="text-muted" role="status">
        {problem === "missing"
          ? t("settings.general.micTest.unavailable")
          : problem === "failed"
            ? (detail ?? t("settings.general.micTest.failed"))
            : testing
              ? heard
                ? t("settings.general.micTest.heard")
                : t("settings.general.micTest.speak")
              : t("settings.general.micTest.idle")}
      </p>
    </div>
  );
};
