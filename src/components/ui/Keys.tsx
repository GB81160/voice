import React from "react";
import { shortcutKeys, shortcutText } from "@/features/shortcut/labels";

/** Un raccourci dessiné en touches, lu comme un seul nom ("Ctrl+Win"). */
export const Keys: React.FC<{ binding: string; className?: string }> = ({
  binding,
  className = "",
}) => (
  <span
    role="img"
    aria-label={shortcutText(binding)}
    className={`inline-flex items-center gap-[5px] align-middle ${className}`}
  >
    {shortcutKeys(binding).map((label, i) => (
      <kbd key={`${label}-${i}`} aria-hidden="true" className="ubd-kbd">
        {label}
      </kbd>
    ))}
  </span>
);
