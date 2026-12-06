import React from "react";

interface CardProps extends React.HTMLAttributes<HTMLElement> {
  /** Fond paper-alt, pour les cartes secondaires. */
  alt?: boolean;
  as?: "section" | "div" | "article" | "li";
}

/** Carte de la charte : paper, bordure line de 1 px, rayon 16 px, ombre quasi nulle. */
export const Card: React.FC<CardProps> = ({
  alt = false,
  as: Tag = "section",
  className = "",
  children,
  ...props
}) => (
  <Tag className={`${alt ? "ubd-card-alt" : "ubd-card"} ${className}`} {...props}>
    {children}
  </Tag>
);

type BadgeTone = "neutral" | "accent" | "success" | "warning" | "danger";

/** Un état en un mot. */
export const Badge: React.FC<{
  tone?: BadgeTone;
  children: React.ReactNode;
  className?: string;
}> = ({ tone = "neutral", children, className = "" }) => (
  <span
    className={`ubd-badge ${tone === "neutral" ? "" : `ubd-badge--${tone}`} ${className}`}
  >
    {children}
  </span>
);

type NoticeTone = "info" | "success" | "warning" | "danger";

/** Message en ligne ; les erreurs utilisent les jetons danger. */
export const Notice: React.FC<{
  tone?: NoticeTone;
  icon?: React.ReactNode;
  children: React.ReactNode;
  className?: string;
}> = ({ tone = "info", icon, children, className = "" }) => (
  <div
    role={tone === "danger" ? "alert" : "status"}
    className={`ubd-notice ${tone === "info" ? "" : `ubd-notice--${tone}`} ${className}`}
  >
    {icon && <span className="mt-[1px] shrink-0">{icon}</span>}
    <div className="min-w-0 flex-1">{children}</div>
  </div>
);

/** Barre de progression déterminée, valeur de 0 à 1. */
export const ProgressBar: React.FC<{ value: number; label: string }> = ({
  value,
  label,
}) => {
  const percent = Math.round(Math.max(0, Math.min(1, value)) * 100);
  return (
    <div
      className="ubd-progress"
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={percent}
    >
      <span style={{ width: `${percent}%` }} />
    </div>
  );
};
