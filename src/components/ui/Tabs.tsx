import React, { useRef } from "react";

export interface TabItem<T extends string> {
  id: T;
  label: string;
  icon?: React.ReactNode;
}

interface TabsProps<T extends string> {
  items: readonly TabItem<T>[];
  value: T;
  onChange: (id: T) => void;
  label: string;
  /** "bar" : barre de commande de la charte (sombre) ; "side" : liste verticale (claire). */
  variant?: "bar" | "side";
  /** Préfixe des ids des onglets et des panneaux. */
  idPrefix: string;
  className?: string;
}

export const tabId = (prefix: string, id: string) => `${prefix}-tab-${id}`;
export const panelId = (prefix: string, id: string) => `${prefix}-panel-${id}`;

/**
 * Onglets (WAI-ARIA, activation automatique) : les flèches déplacent et sélectionnent,
 * Début/Fin sautent aux bouts. Seul l'onglet sélectionné est dans l'ordre de Tab.
 */
export function Tabs<T extends string>({
  items,
  value,
  onChange,
  label,
  variant = "bar",
  idPrefix,
  className = "",
}: TabsProps<T>) {
  const refs = useRef(new Map<T, HTMLButtonElement>());
  const vertical = variant === "side";

  const onKeyDown = (e: React.KeyboardEvent) => {
    const at = items.findIndex((item) => item.id === value);
    const next = (to: number) => {
      e.preventDefault();
      const target = items[(to + items.length) % items.length];
      onChange(target.id);
      refs.current.get(target.id)?.focus();
    };
    const forward = vertical ? "ArrowDown" : "ArrowRight";
    const backward = vertical ? "ArrowUp" : "ArrowLeft";
    if (e.key === forward) next(at + 1);
    else if (e.key === backward) next(at - 1);
    else if (e.key === "Home") next(0);
    else if (e.key === "End") next(items.length - 1);
  };

  return (
    <div
      role="tablist"
      aria-label={label}
      aria-orientation={vertical ? "vertical" : "horizontal"}
      onKeyDown={onKeyDown}
      className={`${vertical ? "flex flex-col gap-[3px]" : "ubd-tabs"} ${className}`}
    >
      {items.map((item) => {
        const selected = item.id === value;
        return (
          <button
            key={item.id}
            ref={(el) => {
              if (el) refs.current.set(item.id, el);
              else refs.current.delete(item.id);
            }}
            type="button"
            role="tab"
            id={tabId(idPrefix, item.id)}
            aria-selected={selected}
            aria-controls={panelId(idPrefix, item.id)}
            tabIndex={selected ? 0 : -1}
            onClick={() => onChange(item.id)}
            className={vertical ? "ubd-side-tab" : "ubd-tab"}
          >
            {item.icon}
            <span className={vertical ? "min-w-0 py-[8px] leading-[1.3]" : "truncate"}>{item.label}</span>
          </button>
        );
      })}
    </div>
  );
}

/** Le panneau de l'onglet sélectionné. */
export const TabPanel: React.FC<{
  idPrefix: string;
  id: string;
  children: React.ReactNode;
  className?: string;
}> = ({ idPrefix, id, children, className = "" }) => (
  <div
    role="tabpanel"
    id={panelId(idPrefix, id)}
    aria-labelledby={tabId(idPrefix, id)}
    tabIndex={0}
    className={className}
  >
    {children}
  </div>
);
