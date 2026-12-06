import React, { useId } from "react";
import { useTranslation } from "react-i18next";
import { SORT_ORDERS, type SortOrder } from "@/lib/collection/collection";
import { SearchField } from "./SearchField";

/** Recherche et tri au-dessus des listes du dictionnaire et des snippets. */
export const ListToolbar: React.FC<{
  query: string;
  onQuery: (q: string) => void;
  sort: SortOrder;
  onSort: (s: SortOrder) => void;
  searchLabel: string;
  searchPlaceholder: string;
  /** Les snippets n'ont pas de favoris. */
  orders?: readonly SortOrder[];
}> = ({ query, onQuery, sort, onSort, searchLabel, searchPlaceholder, orders = SORT_ORDERS }) => {
  const { t } = useTranslation();
  const sortId = useId();
  return (
    <div className="flex flex-wrap items-center gap-u3">
      <SearchField
        className="min-w-[220px] flex-1"
        value={query}
        onChange={onQuery}
        label={searchLabel}
        placeholder={searchPlaceholder}
      />
      <label htmlFor={sortId} className="sr-only">
        {t("list.sort.label")}
      </label>
      <select
        id={sortId}
        value={sort}
        onChange={(e) => {
          const next = orders.find((o) => o === e.target.value);
          if (next) onSort(next);
        }}
        className="ubd-field w-auto min-w-[190px]"
      >
        {orders.map((order) => (
          <option key={order} value={order}>
            {t(`list.sort.${order}`)}
          </option>
        ))}
      </select>
    </div>
  );
};

/** Affiché tant que des éléments sont cochés : combien, et quoi en faire. */
export const SelectionBar: React.FC<{
  count: number;
  onClear: () => void;
  onDelete: () => void;
}> = ({ count, onClear, onDelete }) => {
  const { t } = useTranslation();
  return (
    <div
      role="region"
      aria-label={t("list.selection.label")}
      className="flex flex-wrap items-center justify-between gap-u3 rounded-bar border border-accent-line bg-accent-soft px-u5 py-u3"
    >
      <p className="font-medium text-ink" aria-live="polite">
        {t("list.selection.count", { count })}
      </p>
      <div className="flex gap-u3">
        <button type="button" className="ubd-button ubd-button--quiet ubd-button--small" onClick={onClear}>
          {t("list.selection.clear")}
        </button>
        <button type="button" className="ubd-button ubd-button--danger ubd-button--small" onClick={onDelete}>
          {t("list.selection.delete", { count })}
        </button>
      </div>
    </div>
  );
};
