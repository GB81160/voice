import React, { useId } from "react";

interface SettingRowProps {
  title: string;
  /** Une phrase sur ce que fait le réglage, du point de vue de la personne. */
  description?: string;
  /** Affiche le contrôle, à partir des ids qui le nomment et le décrivent. */
  children: (ids: { labelId: string; descriptionId?: string }) => React.ReactNode;
  disabled?: boolean;
}

/** Un réglage : son titre et sa phrase à gauche, le contrôle à droite. */
export const SettingRow: React.FC<SettingRowProps> = ({
  title,
  description,
  children,
  disabled = false,
}) => {
  const id = useId();
  const labelId = `${id}-label`;
  const descriptionId = description ? `${id}-description` : undefined;
  return (
    <div
      className={`flex items-center justify-between gap-u5 px-u7 py-u4 ${disabled ? "opacity-60" : ""}`}
    >
      <div className="min-w-0 flex-1">
        <p id={labelId} className="font-medium text-ink">
          {title}
        </p>
        {description && (
          <p id={descriptionId} className="mt-[2px] text-muted">
            {description}
          </p>
        )}
      </div>
      <div className="flex shrink-0 items-center gap-u3">
        {children({ labelId, descriptionId })}
      </div>
    </div>
  );
};

/** Une carte titrée de lignes de réglage, séparées par des bordures line. */
export const SettingsSection: React.FC<{
  id?: string;
  title: string;
  lead?: string;
  children: React.ReactNode;
}> = ({ id, title, lead, children }) => {
  const headingId = useId();
  return (
    <section
      id={id}
      aria-labelledby={headingId}
      className="ubd-card overflow-hidden"
    >
      <header className="px-u7 pt-u6 pb-u3">
        <h2 id={headingId} className="ubd-card-title">
          {title}
        </h2>
        {lead && <p className="mt-[2px] text-muted">{lead}</p>}
      </header>
      <div className="divide-y divide-line border-t border-line">{children}</div>
    </section>
  );
};

export interface SelectOption<T extends string> {
  value: T;
  label: string;
}

/** Un select natif dans un champ de la charte : clavier et lecteur d'écran sans effort. */
export function Select<T extends string>({
  value,
  options,
  onChange,
  labelledBy,
  describedBy,
  disabled = false,
  className = "",
}: {
  value: T;
  options: SelectOption<T>[];
  onChange: (value: T) => void;
  labelledBy: string;
  describedBy?: string;
  disabled?: boolean;
  className?: string;
}) {
  return (
    <select
      className={`ubd-field w-auto min-w-[200px] ${className}`}
      value={value}
      aria-labelledby={labelledBy}
      aria-describedby={describedBy}
      disabled={disabled}
      onChange={(e) => {
        const next = options.find((o) => o.value === e.target.value);
        if (next) onChange(next.value);
      }}
    >
      {options.map((o) => (
        <option key={o.value} value={o.value}>
          {o.label}
        </option>
      ))}
    </select>
  );
}
