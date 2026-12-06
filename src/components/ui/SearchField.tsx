import React, { useId } from "react";
import { Search } from "lucide-react";

/** Un champ de recherche avec sa loupe ; le libellé sert aux lecteurs d'écran. */
export const SearchField: React.FC<{
  value: string;
  onChange: (value: string) => void;
  label: string;
  placeholder: string;
  className?: string;
}> = ({ value, onChange, label, placeholder, className = "" }) => {
  const id = useId();
  return (
    <div className={`relative ${className}`}>
      <label htmlFor={id} className="sr-only">
        {label}
      </label>
      <Search
        size={16}
        strokeWidth={1.5}
        aria-hidden="true"
        className="pointer-events-none absolute top-1/2 left-u4 -translate-y-1/2 text-muted"
      />
      <input
        id={id}
        type="search"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        className="ubd-field ubd-field--icon"
      />
    </div>
  );
};
