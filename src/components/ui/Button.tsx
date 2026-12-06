import React from "react";

type Variant = "primary" | "secondary" | "quiet" | "danger";

interface ButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  small?: boolean;
  /** Icône Lucide dessinée avant le libellé. */
  icon?: React.ReactNode;
}

/** Bouton de la charte : primary en accent avec texte ink, secondary en accent-soft. */
export const Button: React.FC<ButtonProps> = ({
  variant = "secondary",
  small = false,
  icon,
  className = "",
  type = "button",
  children,
  ...props
}) => {
  const classes = [
    "ubd-button",
    variant === "primary" ? "ubd-button--primary" : "",
    variant === "quiet" ? "ubd-button--quiet" : "",
    variant === "danger" ? "ubd-button--danger" : "",
    small ? "ubd-button--small" : "",
    className,
  ]
    .filter(Boolean)
    .join(" ");
  return (
    <button type={type} className={classes} {...props}>
      {icon}
      {children}
    </button>
  );
};

interface IconButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  /** Nom accessible, affiché aussi en infobulle. */
  label: string;
}

/** Un bouton carré à icône seule ; `label` le nomme pour les lecteurs d'écran. */
export const IconButton: React.FC<IconButtonProps> = ({
  label,
  className = "",
  type = "button",
  children,
  ...props
}) => (
  <button
    type={type}
    aria-label={label}
    title={label}
    className={`ubd-icon-button ${className}`}
    {...props}
  >
    {children}
  </button>
);
