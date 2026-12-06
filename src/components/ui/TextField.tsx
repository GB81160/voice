import React, { useId } from "react";

interface TextFieldProps {
  label: string;
  value: string;
  onChange: (value: string) => void;
  hint?: string;
  error?: string | null;
  multiline?: boolean;
  rows?: number;
  maxLength?: number;
  placeholder?: string;
  autoFocus?: boolean;
  /** Affiché à droite du libellé, par exemple un nombre de caractères. */
  aside?: React.ReactNode;
}

/** Un champ avec libellé, aide et erreur, reliés pour les lecteurs d'écran. */
export const TextField: React.FC<TextFieldProps> = ({
  label,
  value,
  onChange,
  hint,
  error,
  multiline = false,
  rows = 5,
  maxLength,
  placeholder,
  autoFocus,
  aside,
}) => {
  const id = useId();
  const hintId = hint ? `${id}-hint` : undefined;
  const errorId = error ? `${id}-error` : undefined;
  const describedBy = [hintId, errorId].filter(Boolean).join(" ") || undefined;
  const common = {
    id,
    value,
    placeholder,
    autoFocus,
    maxLength,
    "aria-invalid": error ? true : undefined,
    "aria-describedby": describedBy,
    className: "ubd-field",
  };
  return (
    <div className="flex flex-col gap-u2">
      <div className="flex items-baseline justify-between gap-u3">
        <label htmlFor={id} className="font-medium text-ink">
          {label}
        </label>
        {aside}
      </div>
      {multiline ? (
        <textarea {...common} rows={rows} onChange={(e) => onChange(e.target.value)} />
      ) : (
        <input {...common} type="text" onChange={(e) => onChange(e.target.value)} />
      )}
      {hint && (
        <p id={hintId} className="text-muted">
          {hint}
        </p>
      )}
      {error && (
        <p id={errorId} className="font-medium text-danger-ink">
          {error}
        </p>
      )}
    </div>
  );
};
