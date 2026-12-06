import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { History, SearchX, Trash2 } from "lucide-react";
import { PageHeader } from "@/components/layout/PageHeader";
import { Button } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Card";
import { ConfirmDialog } from "@/components/ui/Dialog";
import { EmptyState } from "@/components/ui/EmptyState";
import { SearchField } from "@/components/ui/SearchField";
import { DictationList } from "@/features/history/DictationList";
import { useHistoryList } from "@/features/history/useHistoryList";
import { notify } from "@/stores/noticeStore";

export const HistoryScreen: React.FC = () => {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  const history = useHistoryList(query);
  const [askClear, setAskClear] = useState(false);
  const [busy, setBusy] = useState(false);
  const searching = query.trim().length > 0;

  return (
    <div className="flex flex-col gap-u7">
      <PageHeader title={t("history.title")} lead={t("history.lead")} />

      <SearchField
        value={query}
        onChange={setQuery}
        label={t("history.search.label")}
        placeholder={t("history.search.placeholder")}
      />

      {history.error && (
        <Notice tone="danger">
          {t("history.loadFailed")}{" "}
          <button type="button" className="font-semibold underline underline-offset-2" onClick={history.reload}>
            {t("common.retry")}
          </button>
        </Notice>
      )}

      {history.loading ? (
        <p className="text-muted">{t("common.loading")}</p>
      ) : history.items.length === 0 ? (
        searching ? (
          <EmptyState icon={<SearchX size={22} strokeWidth={1.5} aria-hidden="true" />} title={t("history.search.noMatchTitle")}>
            {t("history.search.noMatch", { query: query.trim() })}
          </EmptyState>
        ) : (
          <EmptyState icon={<History size={22} strokeWidth={1.5} aria-hidden="true" />} title={t("history.empty.title")}>
            {t("history.empty.body")}
          </EmptyState>
        )
      ) : (
        <>
          <p className="sr-only" role="status">
            {t("history.count", { count: history.items.length })}
          </p>
          <DictationList items={history.items} highlight={query} onDelete={history.remove} />
          {history.hasMore && (
            <div className="flex justify-center">
              <Button onClick={history.loadMore} disabled={history.loadingMore}>
                {history.loadingMore ? t("common.loading") : t("history.more")}
              </Button>
            </div>
          )}
        </>
      )}

      <footer className="flex flex-wrap items-center justify-between gap-u4 border-t border-line pt-u5">
        <p className="text-muted">{t("history.retention")}</p>
        <Button
          variant="quiet"
          disabled={history.items.length === 0 && !searching}
          onClick={() => setAskClear(true)}
          icon={<Trash2 size={16} strokeWidth={1.5} aria-hidden="true" />}
        >
          {t("history.clear.button")}
        </Button>
      </footer>

      <ConfirmDialog
        open={askClear}
        title={t("history.clear.title")}
        description={t("history.clear.body")}
        confirmLabel={t("history.clear.confirm")}
        busy={busy}
        onClose={() => setAskClear(false)}
        onConfirm={async () => {
          setBusy(true);
          const ok = await history.clear();
          setBusy(false);
          setAskClear(false);
          if (!ok) notify({ title: t("history.clear.failed") });
        }}
      />
    </div>
  );
};
