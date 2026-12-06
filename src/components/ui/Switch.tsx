import React from "react";

interface SwitchProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  /** Id du libellé visible qui nomme l'interrupteur. */
  labelledBy?: string;
  /** Nom accessible quand aucun libellé visible ne désigne l'interrupteur. */
  label?: string;
  describedBy?: string;
}

/** Interrupteur marche/arrêt avec role="switch" : Espace et Entrée le basculent. */
export const Switch: React.FC<SwitchProps> = ({
  checked,
  onChange,
  disabled = false,
  labelledBy,
  label,
  describedBy,
}) => (
  <button
    type="button"
    role="switch"
    aria-checked={checked}
    aria-labelledby={labelledBy}
    aria-label={labelledBy ? undefined : label}
    aria-describedby={describedBy}
    disabled={disabled}
    onClick={() => onChange(!checked)}
    className="ubd-switch"
  />
);
