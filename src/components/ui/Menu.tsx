import React, { useEffect, useId, useRef, useState } from "react";

export interface MenuItem {
  label: string;
  icon?: React.ReactNode;
  onSelect: () => void;
  danger?: boolean;
  disabled?: boolean;
}

interface MenuProps {
  /** Le déclencheur, à qui l'on passe ses props (liaisons aria, ref, clic). */
  trigger: (props: {
    ref: React.Ref<HTMLButtonElement>;
    "aria-haspopup": "menu";
    "aria-expanded": boolean;
    "aria-controls": string;
    onClick: () => void;
    onKeyDown: (e: React.KeyboardEvent) => void;
  }) => React.ReactNode;
  items: MenuItem[];
  /** Où s'ouvre la liste, par rapport au déclencheur. */
  placement?: "bottom-end" | "bottom-start" | "top-start";
  label: string;
  onOpenChange?: (open: boolean) => void;
  className?: string;
}

/**
 * Un bouton de menu (motif WAI-ARIA) : les flèches déplacent, Début/Fin sautent aux bouts,
 * Échap et Tab ferment, un clic à l'extérieur ferme. Le focus revient au déclencheur.
 */
export const Menu: React.FC<MenuProps> = ({
  trigger,
  items,
  placement = "bottom-end",
  label,
  onOpenChange,
  className = "inline-flex",
}) => {
  const [open, setOpenState] = useState(false);
  const wrapper = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const id = useId();
  const focusFirst = useRef<"first" | "last">("first");

  const setOpen = (next: boolean) => {
    setOpenState(next);
    onOpenChange?.(next);
  };

  const enabledItems = () =>
    [...(list.current?.querySelectorAll<HTMLButtonElement>("[role='menuitem']:not(:disabled)") ?? [])];

  useEffect(() => {
    if (!open) return;
    const all = enabledItems();
    (focusFirst.current === "last" ? all[all.length - 1] : all[0])?.focus();
    const onDown = (e: PointerEvent) => {
      if (!wrapper.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", onDown, true);
    return () => document.removeEventListener("pointerdown", onDown, true);
  }, [open]);

  const close = (refocus = true) => {
    setOpen(false);
    if (refocus) button.current?.focus();
  };

  const onListKey = (e: React.KeyboardEvent) => {
    const all = enabledItems();
    const at = all.indexOf(document.activeElement as HTMLButtonElement);
    const move = (to: number) => {
      e.preventDefault();
      all[(to + all.length) % all.length]?.focus();
    };
    switch (e.key) {
      case "ArrowDown":
        return move(at + 1);
      case "ArrowUp":
        return move(at - 1);
      case "Home":
        return move(0);
      case "End":
        return move(all.length - 1);
      case "Escape":
        e.preventDefault();
        e.stopPropagation();
        return close();
      case "Tab":
        return close(false);
    }
  };

  const position =
    placement === "top-start"
      ? "bottom-[calc(100%+6px)] start-0"
      : placement === "bottom-start"
        ? "top-[calc(100%+6px)] start-0"
        : "top-[calc(100%+6px)] end-0";

  return (
    <div ref={wrapper} className={`relative ${className}`}>
      {trigger({
        ref: button,
        "aria-haspopup": "menu",
        "aria-expanded": open,
        "aria-controls": id,
        onClick: () => {
          focusFirst.current = "first";
          setOpen(!open);
        },
        onKeyDown: (e) => {
          if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            e.preventDefault();
            focusFirst.current = e.key === "ArrowUp" ? "last" : "first";
            setOpen(true);
          }
        },
      })}
      {open && (
        <div ref={list} id={id} role="menu" aria-label={label} className={`ubd-menu ${position}`} onKeyDown={onListKey}>
          {items.map((item) => (
            <button
              key={item.label}
              type="button"
              role="menuitem"
              tabIndex={-1}
              disabled={item.disabled}
              className={`ubd-menu-item ${item.danger ? "ubd-menu-item--danger" : ""}`}
              onClick={() => {
                close();
                item.onSelect();
              }}
            >
              {item.icon}
              <span className="truncate">{item.label}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
};
