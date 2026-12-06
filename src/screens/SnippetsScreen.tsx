import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowRight, Download, Ellipsis, Pencil, Plus, SearchX, TextQuote, Trash2, Upload } from "lucide-react";
import { PageHeader } from "@/components/layout/PageHeader";
import { Button, IconButton } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Card";
import { ConfirmDialog, Dialog } from "@/components/ui/Dialog";
import { EmptyState } from "@/components/ui/EmptyState";
import { ListToolbar, SelectionBar } from "@/components/ui/ListToolbar";
import { Menu } from "@/components/ui/Menu";
import { TextField } from "@/components/ui/TextField";
import {
  isRiskyTrigger,
  SNIPPET_SUGGESTIONS,
  validateSnippetDraft,
  type SnippetDraft,
  type SnippetSuggestion,
} from "@/features/snippets/logic";
import {
  SNIPPET_MAX_LENGTH,
  snippetAdd,
  snippetDelete,
  snippetExportCsv,
  snippetImportCsv,
  snippetList,
  snippetUpdate,
} from "@/lib/api/snippets";
import type { Snippet } from "@/lib/api/types";
import { filterItems, pruneSelected, sortItems, toggleSelected, type SortOrder } from "@/lib/collection/collection";
import { useCollection } from "@/lib/collection/useCollection";
import { pickCsvToExport, pickCsvToImport } from "@/lib/csvDialog";
import { errorDetail } from "@/lib/api/invoke";
import { notify } from "@/stores/noticeStore";

const icon16 = { size: 16, strokeWidth: 1.5, "aria-hidden": true } as const;
const SNIPPET_ORDERS = ["alpha", "newest", "oldest"] as const;
const countFormat = new Intl.NumberFormat("fr-FR");

/** Ce sur quoi s'ouvre le dialogue : un snippet existant, une suggestion, ou rien. */
type DialogTarget = { editing: Snippet | null; preset?: SnippetDraft };

/** « Tu dis … → Voice écrit … », mis à jour pendant que les champs changent. */
const SnippetPreview: React.FC<{ draft: SnippetDraft }> = ({ draft }) => {
  const { t } = useTranslation();
  const trigger = draft.trigger.trim();
  const expansion = draft.expansion.trim();
  if (!trigger || !expansion) return null;
  return (
    <div className="rounded-control border border-line bg-paper-alt px-u5 py-u4" aria-live="polite">
      <p className="ubd-eyebrow">{t("snippets.preview.title")}</p>
      <p className="mt-u2 text-ink">
        {t("snippets.preview.say", { sentence: t("snippets.preview.sentence", { trigger }) })}
      </p>
      <p className="mt-u2 text-muted">{t("snippets.preview.writes")}</p>
      <p className="mt-u1 max-h-[160px] overflow-auto whitespace-pre-wrap break-words text-ink">
        {t("snippets.preview.result", { expansion })}
      </p>
    </div>
  );
};

const SnippetDialog: React.FC<{
  target: DialogTarget;
  snippets: Snippet[];
  onClose: () => void;
  onSaved: () => void;
}> = ({ target, snippets, onClose, onSaved }) => {
  const { t } = useTranslation();
  const { editing } = target;
  const [draft, setDraft] = useState<SnippetDraft>({
    trigger: editing?.trigger ?? target.preset?.trigger ?? "",
    expansion: editing?.expansion ?? target.preset?.expansion ?? "",
  });
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const error = validateSnippetDraft(draft, snippets, editing?.id ?? null);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setTouched(true);
    if (error) return;
    setBusy(true);
    try {
      if (editing) await snippetUpdate(editing.id, draft.trigger.trim(), draft.expansion);
      else await snippetAdd(draft.trigger.trim(), draft.expansion);
      onSaved();
      onClose();
    } catch (err) {
      console.error("Failed to save a snippet:", err);
      notify({ title: t("snippets.errors.save"), detail: errorDetail(err) });
    } finally {
      setBusy(false);
    }
  };

  const fieldError = (keys: string[]) => (touched && error && keys.includes(error) ? t(`snippets.errors.${error}`) : null);

  return (
    <Dialog
      open
      onClose={onClose}
      title={editing ? t("snippets.dialog.editTitle") : t("snippets.dialog.addTitle")}
      description={t("snippets.dialog.lead")}
      width={560}
    >
      <form className="flex flex-col gap-u5" onSubmit={submit} noValidate>
        <TextField
          label={t("snippets.dialog.trigger")}
          value={draft.trigger}
          onChange={(trigger) => setDraft({ ...draft, trigger })}
          placeholder={t("snippets.dialog.triggerPlaceholder")}
          hint={
            isRiskyTrigger(draft.trigger)
              ? t("snippets.dialog.triggerRisky")
              : t("snippets.dialog.triggerHint")
          }
          autoFocus={!target.preset}
          error={fieldError(["triggerEmpty", "duplicate"])}
        />
        <TextField
          label={t("snippets.dialog.expansion")}
          value={draft.expansion}
          onChange={(expansion) => setDraft({ ...draft, expansion })}
          placeholder={t("snippets.dialog.expansionPlaceholder")}
          multiline
          rows={6}
          maxLength={SNIPPET_MAX_LENGTH}
          aside={
            <span className="text-muted tabular-nums" aria-live="polite">
              {t("snippets.dialog.counter", {
                value: countFormat.format(draft.expansion.length),
                max: countFormat.format(SNIPPET_MAX_LENGTH),
              })}
            </span>
          }
          error={fieldError(["expansionEmpty", "tooLong"])}
          autoFocus={!!target.preset}
        />
        <SnippetPreview draft={draft} />
        <div className="flex justify-end gap-u3 border-t border-line pt-u4">
          <Button variant="quiet" onClick={onClose} disabled={busy}>
            {t("common.cancel")}
          </Button>
          <Button variant="primary" type="submit" disabled={busy}>
            {editing ? t("common.save") : t("snippets.dialog.add")}
          </Button>
        </div>
      </form>
    </Dialog>
  );
};

const SnippetRow: React.FC<{
  snippet: Snippet;
  selected: boolean;
  onToggle: () => void;
  onEdit: () => void;
  onDelete: () => void;
}> = ({ snippet, selected, onToggle, onEdit, onDelete }) => {
  const { t } = useTranslation();
  return (
    <li
      className={`ubd-row flex items-start gap-u4 px-u5 py-u4 ${selected ? "bg-accent-soft" : "hover:bg-paper-alt"}`}
      data-selected={selected}
    >
      <input
        type="checkbox"
        className="ubd-check ubd-reveal mt-[3px]"
        checked={selected}
        onChange={onToggle}
        aria-label={t("list.select", { name: snippet.trigger })}
      />
      <button
        type="button"
        onClick={onEdit}
        className="flex min-w-0 flex-1 items-start gap-u4 rounded-control text-start focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus"
        aria-label={t("snippets.row.edit", { name: snippet.trigger })}
      >
        <span className="w-[30%] min-w-[140px] shrink-0">
          <span className="inline-flex max-w-full rounded-chip border border-accent-line bg-accent-soft px-u3 py-[2px] font-semibold text-ink">
            <span className="truncate">« {snippet.trigger} »</span>
          </span>
        </span>
        <ArrowRight size={16} strokeWidth={1.5} aria-hidden="true" className="mt-[4px] shrink-0 text-muted" />
        <span className="sr-only">{t("snippets.row.becomes")}</span>
        <span className="line-clamp-3 min-w-0 flex-1 whitespace-pre-line break-words text-ink">{snippet.expansion}</span>
      </button>
      <span className="ubd-reveal flex shrink-0 items-center">
        <IconButton label={t("snippets.row.edit", { name: snippet.trigger })} onClick={onEdit}>
          <Pencil {...icon16} />
        </IconButton>
        <IconButton label={t("snippets.row.delete", { name: snippet.trigger })} onClick={onDelete}>
          <Trash2 {...icon16} />
        </IconButton>
      </span>
    </li>
  );
};

export const SnippetsScreen: React.FC = () => {
  const { t } = useTranslation();
  const list = useCollection(snippetList);
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SortOrder>("alpha");
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [dialog, setDialog] = useState<DialogTarget | null>(null);
  const [toDelete, setToDelete] = useState<number[] | null>(null);
  const [busy, setBusy] = useState(false);

  const shown = useMemo(
    () => sortItems(filterItems(list.items, query, (s) => [s.trigger, s.expansion]), sort, (s) => s.trigger),
    [list.items, query, sort],
  );
  const selection = pruneSelected(selected, list.items);

  const importCsv = async () => {
    try {
      const path = await pickCsvToImport(t("list.csv.filter"));
      if (!path) return;
      const report = await snippetImportCsv(path);
      await list.reload();
      if (report.skipped > 0) {
        notify({
          level: "warning",
          title: t("list.csv.skipped", { count: report.skipped }),
          detail: t("list.csv.report", { added: report.added, updated: report.updated }),
        });
      }
    } catch (e) {
      console.error("Failed to import snippets:", e);
      notify({ title: t("list.csv.importFailed"), detail: errorDetail(e) });
    }
  };

  const exportCsv = async () => {
    try {
      const path = await pickCsvToExport(t("list.csv.filter"), t("snippets.exportName"));
      if (path) await snippetExportCsv(path);
    } catch (e) {
      console.error("Failed to export snippets:", e);
      notify({ title: t("list.csv.exportFailed"), detail: errorDetail(e) });
    }
  };

  const add = () => setDialog({ editing: null });
  const suggest = (key: SnippetSuggestion) =>
    setDialog({
      editing: null,
      preset: {
        trigger: t(`snippets.suggestions.${key}.trigger`),
        expansion: t(`snippets.suggestions.${key}.expansion`),
      },
    });

  return (
    <div className="flex flex-col gap-u6">
      <PageHeader
        title={t("snippets.title")}
        lead={t("snippets.lead")}
        actions={
          <>
            <Menu
              label={t("list.more")}
              items={[{ label: t("list.csv.export"), icon: <Download {...icon16} />, onSelect: () => void exportCsv() }]}
              trigger={(props) => (
                <button type="button" {...props} aria-label={t("list.more")} title={t("list.more")} className="ubd-icon-button h-[38px] w-[38px]">
                  <Ellipsis {...icon16} />
                </button>
              )}
            />
            <Button icon={<Upload {...icon16} />} onClick={() => void importCsv()}>
              {t("list.csv.import")}
            </Button>
            <Button variant="primary" icon={<Plus {...icon16} />} onClick={add}>
              {t("snippets.add")}
            </Button>
          </>
        }
      />

      {list.loading ? (
        <p className="text-muted">{t("common.loading")}</p>
      ) : list.error ? (
        <Notice tone="danger">
          <p className="font-semibold">{list.missing ? t("common.unavailableTitle") : t("snippets.errors.load")}</p>
          <p className="mt-[2px]">{list.missing ? t("common.unavailableBody") : t("common.retryHint")}</p>
          <Button small className="mt-u3" onClick={() => void list.reload()}>
            {t("common.retry")}
          </Button>
        </Notice>
      ) : list.items.length === 0 ? (
        <EmptyState
          icon={<TextQuote size={22} strokeWidth={1.5} aria-hidden="true" />}
          title={t("snippets.empty.title")}
          actions={
            <>
              <Button variant="primary" icon={<Plus {...icon16} />} onClick={add}>
                {t("snippets.add")}
              </Button>
              <Button icon={<Upload {...icon16} />} onClick={() => void importCsv()}>
                {t("list.csv.import")}
              </Button>
            </>
          }
        >
          {t("snippets.empty.body")}
          <span className="mt-u5 block">
            <span className="ubd-eyebrow block">{t("snippets.suggestions.title")}</span>
            <span className="mt-u3 flex flex-wrap justify-center gap-u2">
              {SNIPPET_SUGGESTIONS.map((key) => (
                <button key={key} type="button" className="ubd-chip" onClick={() => suggest(key)}>
                  <Plus {...icon16} />
                  {t(`snippets.suggestions.${key}.trigger`)}
                </button>
              ))}
            </span>
          </span>
        </EmptyState>
      ) : (
        <>
          <ListToolbar
            query={query}
            onQuery={setQuery}
            sort={sort}
            onSort={setSort}
            orders={SNIPPET_ORDERS}
            searchLabel={t("snippets.search.label")}
            searchPlaceholder={t("snippets.search.placeholder")}
          />
          {selection.size > 0 && (
            <SelectionBar count={selection.size} onClear={() => setSelected(new Set())} onDelete={() => setToDelete([...selection])} />
          )}
          {shown.length === 0 ? (
            <EmptyState icon={<SearchX size={22} strokeWidth={1.5} aria-hidden="true" />} title={t("list.noMatchTitle")}>
              {t("list.noMatch", { query: query.trim() })}
            </EmptyState>
          ) : (
            <section aria-label={t("snippets.listLabel")} className="ubd-card overflow-hidden">
              <div className="flex items-center gap-u4 border-b border-line bg-paper-alt px-u5 py-u2 text-[11px] font-semibold text-muted">
                <span className="w-[18px]" aria-hidden="true" />
                <span className="flex min-w-0 flex-1 items-center gap-u4">
                  <span className="w-[30%] min-w-[140px] shrink-0">{t("snippets.columns.trigger")}</span>
                  <span className="w-[16px] shrink-0" aria-hidden="true" />
                  <span>{t("snippets.columns.expansion")}</span>
                </span>
                <span className="w-[76px] shrink-0" aria-hidden="true" />
              </div>
              <ul className="divide-y divide-line">
                {shown.map((snippet) => (
                  <SnippetRow
                    key={snippet.id}
                    snippet={snippet}
                    selected={selection.has(snippet.id)}
                    onToggle={() => setSelected(toggleSelected(selection, snippet.id))}
                    onEdit={() => setDialog({ editing: snippet })}
                    onDelete={() => setToDelete([snippet.id])}
                  />
                ))}
              </ul>
            </section>
          )}
        </>
      )}

      {dialog && (
        <SnippetDialog
          target={dialog}
          snippets={list.items}
          onClose={() => setDialog(null)}
          onSaved={() => void list.reload()}
        />
      )}
      <ConfirmDialog
        open={toDelete !== null}
        title={t("snippets.delete.title", { count: toDelete?.length ?? 0 })}
        description={t("snippets.delete.body")}
        confirmLabel={t("snippets.delete.confirm", { count: toDelete?.length ?? 0 })}
        busy={busy}
        onClose={() => setToDelete(null)}
        onConfirm={async () => {
          if (!toDelete) return;
          setBusy(true);
          try {
            await snippetDelete(toDelete);
            setSelected(new Set());
            await list.reload();
          } catch (e) {
            console.error("Failed to delete snippets:", e);
            notify({ title: t("snippets.errors.delete"), detail: errorDetail(e) });
          } finally {
            setBusy(false);
            setToDelete(null);
          }
        }}
      />
    </div>
  );
};
