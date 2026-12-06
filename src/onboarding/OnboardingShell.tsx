import React, { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { ArrowLeft } from "lucide-react";
import { VoiceLogo } from "@/components/brand/VoiceLogo";
import { Button } from "@/components/ui/Button";
import { STEPS, type Step } from "./steps";

interface OnboardingShellProps {
  step: Step;
  title: string;
  lead?: React.ReactNode;
  children?: React.ReactNode;
  /** L'action principale, en bas à droite. */
  primary: React.ReactNode;
  /** Une action plus discrète à côté (passer, réessayer…). */
  secondary?: React.ReactNode;
  onBack?: () => void;
}

/** Une étape du premier lancement : logo, progression, H1 et introduction, contenu, actions. */
export const OnboardingShell: React.FC<OnboardingShellProps> = ({
  step,
  title,
  lead,
  children,
  primary,
  secondary,
  onBack,
}) => {
  const { t } = useTranslation();
  const index = STEPS.indexOf(step);
  const heading = useRef<HTMLHeadingElement>(null);
  // Chaque nouvelle étape s'annonce : le focus se pose sur son titre.
  useEffect(() => {
    heading.current?.focus({ preventScroll: true });
  }, [step]);

  return (
    <div className="flex min-h-screen flex-col bg-canvas text-ink">
      <header className="flex items-center justify-between px-u7 pt-u6">
        <VoiceLogo />
        <div className="flex items-center gap-u3">
          <span className="text-muted">
            {t("onboarding.progress", { step: index + 1, count: STEPS.length })}
          </span>
          <ol className="flex gap-[6px]" aria-hidden="true">
            {STEPS.map((s, i) => (
              <li
                key={s}
                className={`h-[6px] rounded-full transition-all ${
                  i === index ? "w-[22px] bg-accent" : i < index ? "w-[6px] bg-accent-line" : "w-[6px] bg-switch-off"
                }`}
              />
            ))}
          </ol>
        </div>
      </header>

      <main className="flex flex-1 items-center justify-center px-u7 py-u6">
        <div className="ubd-card flex w-full max-w-[600px] flex-col gap-u6 p-[34px]">
          <div>
            <h1 ref={heading} tabIndex={-1} className="ubd-page-title focus:outline-none">
              {title}
            </h1>
            {lead && <p className="ubd-lead mt-u2">{lead}</p>}
          </div>
          {children}
          <div className="flex items-center justify-between gap-u3 pt-u2">
            <div>
              {onBack && (
                <Button
                  variant="quiet"
                  onClick={onBack}
                  icon={<ArrowLeft size={16} strokeWidth={1.5} aria-hidden="true" />}
                >
                  {t("onboarding.back")}
                </Button>
              )}
            </div>
            <div className="flex items-center gap-u3">
              {secondary}
              {primary}
            </div>
          </div>
        </div>
      </main>
    </div>
  );
};
