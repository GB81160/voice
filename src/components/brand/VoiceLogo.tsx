import React from "react";
import { useTranslation } from "react-i18next";

/**
 * Le logo de Voice, construit en CSS (PRD §5) : un "V" en Poppins 600, ink sur un
 * carré arrondi accent (26×28, rayon 7 px), puis "Voice" en surtitre.
 */
export const VoiceMark: React.FC<{ size?: number; className?: string }> = ({
  size = 26,
  className = "",
}) => (
  <span
    aria-hidden="true"
    className={`inline-flex shrink-0 items-center justify-center rounded-chip bg-accent font-semibold leading-none text-ink ${className}`}
    style={{
      width: size,
      height: Math.round((size * 28) / 26),
      fontSize: Math.round((size * 20) / 26),
    }}
  >
    V
  </span>
);

export const VoiceLogo: React.FC<{ className?: string }> = ({
  className = "",
}) => {
  const { t } = useTranslation();
  return (
    <span className={`inline-flex items-center gap-u3 ${className}`}>
      <VoiceMark />
      <span className="ubd-eyebrow text-ink">{t("brand.name")}</span>
    </span>
  );
};
