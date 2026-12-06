import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  ArrowRight,
  BookA,
  Download,
  Ellipsis,
  Pencil,
  Plus,
  SearchX,
  Sparkles,
  Star,
  Trash2,
  Upload,
} from "lucide-react";
import { PageHeader } from "@/components/layout/PageHeader";
import { Button, IconButton } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Card";
import { ConfirmDialog, Dialog } from "@/components/ui/Dialog";
import { EmptyState } from "@/components/ui/EmptyState";
import { ListToolbar, SelectionBar } from "@/components/ui/ListToolbar";
import { Menu } from "@/components/ui/Menu";
import { Switch } from "@/components/ui/Switch";
import { TextField } from "@/components/ui/TextField";
import {
  draftFromEntry,
  draftToArgs,
  emptyDictionaryDraft,
  validateDictionaryDraft,
  type DictionaryDraft,
} from "@/features/dictionary/logic";
import {
  dictionaryAdd,
  dictionaryDelete,
  dictionaryExportCsv,
  dictionaryImportCsv,
  dictionaryList,
  dictionarySetStarred,
  dictionaryUpdate,
} from "@/lib/api/dictionary";
import type { DictionaryEntry } from "@/lib/api/types";
import { filterItems, pruneSelected, sortItems, toggleSelected, type SortOrder } from "@/lib/collection/collection";
import { useCollection } from "@/lib/collection/useCollection";
import { pickCsvToExport, pickCsvToImport } from "@/lib/csvDialog";
import { errorDetail } from "@/lib/api/invoke";
import { notify } from "@/stores/noticeStore";

const icon16 = { size: 16, strokeWidth: 1.5, "aria-hidden": true } as const;

/** Ajouter ou modifier un mot ; "Corriger une faute" ajoute la forme mal entendue. */
const EntryDialog: React.FC<{
  open: boolean;
  editing: DictionaryEntry | null;
  entries: DictionaryEntry[];
  onClose: () => void;
  onSaved: () => void;
}> = ({ open, editing, entries, onClose, onSaved }) => {
  const { t } = useTranslation();
  const [draft, setDraft] = useState<DictionaryDraft>(() =>
    editing ? draftFromEntry(editing) : emptyDictionaryDraft(),
  );
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const error = validateDictionaryDraft(draft, entries, editing?.id ?? null);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setTouched(true);
    if (error) return;
    setBusy(true);
    const { word, replacementOf } = draftToArgs(draft);
    try {
      if (editing) await dictionaryUpdate(editing.id, word, replacementOf);
      else await dictionaryAdd(word, replacementOf);
      onSaved();
      onClose();
    } catch (err) {
      console.error("Failed to save a dictionary entry:", err);
      notify({ title: t("dictionary.errors.save"), detail: errorDetail(err) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={editing ? t("dictionary.dialog.editTitle") : t("dictionary.dialog.addTitle")}
      description={t("dictionary.dialog.lead")}
      width={480}
    >
      <form className="flex flex-col gap-u5" onSubmit={submit} noValidate>
        <TextField
          label={draft.isCorrection ? t("dictionary.dialog.correct") : t("dictionary.dialog.word")}
          value={draft.word}
          onChange={(word) => setDraft({ ...draft, word })}
          placeholder={t("dictionary.dialog.wordPlaceholder")}
          autoFocus
          error={touched && (error === "wordEmpty" || error === "duplicate") ? t(`dictionary.errors.${error}`) : null}
        />
        <div className="flex items-center justify-between gap-u4 rounded-control border border-line bg-paper-alt px-u4 py-u3">
          <div>
            <p id="dictionary-correction" className="font-medium">
              {t("dictionary.dialog.correction")}
            </p>
            <p id="dictionary-correction-desc" className="text-muted">
              {t("dictionary.dialog.correctionHint")}
            </p>
          </div>
          <Switch
            checked={draft.isCorrection}
            onChange={(isCorrection) => setDraft({ ...draft, isCorrection })}
            labelledBy="dictionary-correction"
            describedBy="dictionary-correction-desc"
          />
        </div>
        {draft.isCorrection && (
          <TextField
            label={t("dictionary.dialog.heard")}
            value={draft.heard}
            onChange={(heard) => setDraft({ ...draft, heard })}
            placeholder={t("dictionary.dialog.heardPlaceholder")}
            hint={t("dictionary.dialog.heardHint")}
            error={touched && (error === "heardEmpty" || error === "same") ? t(`dictionary.errors.${error}`) : null}
          />
        )}
        <div className="flex justify-end gap-u3 border-t border-line pt-u4">
          <Button variant="quiet" onClick={onClose} disabled={busy}>
            {t("common.cancel")}
          </Button>
          <Button variant="primary" type="submit" disabled={busy}>
            {editing ? t("common.save") : t("dictionary.dialog.add")}
          </Button>
        </div>
      </form>
    </Dialog>
  );
};

/** Un mot en puce ; une correction se lit "entendu → mot". */
const EntryChip: React.FC<{
  entry: DictionaryEntry;
  selected: boolean;
  onToggle: () => void;
  onStar: () => void;
  onEdit: () => void;
  onDelete: () => void;
}> = ({ entry, selected, onToggle, onStar, onEdit, onDelete }) => {
  const { t } = useTranslation();
  const name = entry.replacementOf ? `${entry.replacementOf} → ${entry.word}` : entry.word;
  return (
    <li
      className={`ubd-row ubd-chip min-w-0 pe-[3px] ${selected ? "border-accent-line bg-accent-soft" : "hover:border-line-strong"}`}
      data-selected={selected}
      title={name}
    >
      <input
        type="checkbox"
        className="ubd-check ubd-reveal"
        checked={selected}
        onChange={onToggle}
        aria-label={t("list.select", { name })}
      />
      {entry.replacementOf ? (
        <span className="flex min-w-0 items-center gap-[6px]">
          <span className="truncate text-muted line-through decoration-line-strong">{entry.replacementOf}</span>
          <ArrowRight size={14} strokeWidth={1.5} aria-hidden="true" className="shrink-0 text-muted" />
          <span className="truncate font-medium">{entry.word}</span>
          <span className="sr-only">{t("dictionary.chip.correction")}</span>
        </span>
      ) : (
        <span className="truncate font-medium">{entry.word}</span>
      )}
      {entry.autoLearned && (
        <span title={t("dictionary.chip.learned")} className="inline-flex text-accent-line">
          <Sparkles size={14} strokeWidth={1.5} aria-hidden="true" />
          <span className="sr-only">{t("dictionary.chip.learned")}</span>
        </span>
      )}
      <span className="ms-auto flex shrink-0 items-center">
        <IconButton
          label={entry.starred ? t("dictionary.chip.unstar", { name }) : t("dictionary.chip.star", { name })}
          aria-pressed={entry.starred}
          onClick={onStar}
          className={`h-[28px] w-[28px] ${entry.starred ? "text-ink" : "ubd-reveal"}`}
        >
          <Star size={15} strokeWidth={1.5} aria-hidden="true" fill={entry.starred ? "var(--ubd-accent)" : "none"} />
        </IconButton>
        <IconButton label={t("dictionary.chip.edit", { name })} onClick={onEdit} className="ubd-reveal h-[28px] w-[28px]">
          <Pencil size={15} strokeWidth={1.5} aria-hidden="true" />
        </IconButton>
        <IconButton label={t("dictionary.chip.delete", { name })} onClick={onDelete} className="ubd-reveal h-[28px] w-[28px]">
          <Trash2 size={15} strokeWidth={1.5} aria-hidden="true" />
        </IconButton>
      </span>
    </li>
  );
};

export const DictionaryScreen: React.FC = () => {
  const { t } = useTranslation();
  const list = useCollection(dictionaryList);
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SortOrder>("alpha");
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [dialog, setDialog] = useState<{ editing: DictionaryEntry | null } | null>(null);
  const [toDelete, setToDelete] = useState<number[] | null>(null);
  const [busy, setBusy] = useState(false);

  const shown = useMemo(
    () =>
      sortItems(
        filterItems(list.items, query, (e) => [e.word, e.replacementOf]),
        sort,
        (e) => e.word,
      ),
    [list.items, query, sort],
  );
  const selection = pruneSelected(selected, list.items);

  const star = async (entry: DictionaryEntry) => {
    list.setItems((items) => items.map((e) => (e.id === entry.id ? { ...e, starred: !e.starred } : e)));
    try {
      await dictionarySetStarred(entry.id, !entry.starred);
    } catch (e) {
      console.error("Failed to star an entry:", e);
      notify({ title: t("dictionary.errors.save"), detail: errorDetail(e) });
      void list.reload();
    }
  };

  const importCsv = async () => {
    try {
      const path = await pickCsvToImport(t("list.csv.filter"));
      if (!path) return;
      const report = await dictionaryImportCsv(path);
      await list.reload();
      if (report.skipped > 0) {
        notify({
          level: "warning",
          title: t("list.csv.skipped", { count: report.skipped }),
          detail: t("list.csv.report", { added: report.added, updated: report.updated }),
        });
      }
    } catch (e) {
      console.error("Failed to import the dictionary:", e);
      notify({ title: t("list.csv.importFailed"), detail: errorDetail(e) });
    }
  };

  const exportCsv = async () => {
    try {
      const path = await pickCsvToExport(t("list.csv.filter"), t("dictionary.exportName"));
      if (path) await dictionaryExportCsv(path);
    } catch (e) {
      console.error("Failed to export the dictionary:", e);
      notify({ title: t("list.csv.exportFailed"), detail: errorDetail(e) });
    }
  };

  const actions = (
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
      <Button variant="primary" icon={<Plus {...icon16} />} onClick={() => setDialog({ editing: null })}>
        {t("dictionary.add")}
      </Button>
    </>
  );

  return (
    <div className="flex flex-col gap-u6">
      <PageHeader title={t("dictionary.title")} lead={t("dictionary.lead")} actions={actions} />

      {list.loading ? (
        <p className="text-muted">{t("common.loading")}</p>
      ) : list.error ? (
        <Notice tone="danger">
          <p className="font-semibold">{list.missing ? t("common.unavailableTitle") : t("dictionary.errors.load")}</p>
          <p className="mt-[2px]">{list.missing ? t("common.unavailableBody") : t("common.retryHint")}</p>
          <Button small className="mt-u3" onClick={() => void list.reload()}>
            {t("common.retry")}
          </Button>
        </Notice>
      ) : list.items.length === 0 ? (
        <EmptyState
          icon={<BookA size={22} strokeWidth={1.5} aria-hidden="true" />}
          title={t("dictionary.empty.title")}
          actions={
            <>
              <Button variant="primary" icon={<Plus {...icon16} />} onClick={() => setDialog({ editing: null })}>
                {t("dictionary.add")}
              </Button>
              <Button icon={<Upload {...icon16} />} onClick={() => void importCsv()}>
                {t("list.csv.import")}
              </Button>
            </>
          }
        >
          {t("dictionary.empty.body")}
        </EmptyState>
      ) : (
        <>
          <ListToolbar
            query={query}
            onQuery={setQuery}
            sort={sort}
            onSort={setSort}
            searchLabel={t("dictionary.search.label")}
            searchPlaceholder={t("dictionary.search.placeholder")}
          />
          {selection.size > 0 && (
            <SelectionBar
              count={selection.size}
              onClear={() => setSelected(new Set())}
              onDelete={() => setToDelete([...selection])}
            />
          )}
          {shown.length === 0 ? (
            <EmptyState icon={<SearchX size={22} strokeWidth={1.5} aria-hidden="true" />} title={t("list.noMatchTitle")}>
              {t("list.noMatch", { query: query.trim() })}
            </EmptyState>
          ) : (
            <section className="ubd-card p-u6" aria-label={t("dictionary.listLabel")}>
              <p className="mb-u4 text-muted">{t("dictionary.count", { count: shown.length })}</p>
              <ul className="grid grid-cols-[repeat(auto-fill,minmax(320px,1fr))] gap-u3">
                {shown.map((entry) => (
                  <EntryChip
                    key={entry.id}
                    entry={entry}
                    selected={selection.has(entry.id)}
                    onToggle={() => setSelected(toggleSelected(selection, entry.id))}
                    onStar={() => void star(entry)}
                    onEdit={() => setDialog({ editing: entry })}
                    onDelete={() => setToDelete([entry.id])}
                  />
                ))}
              </ul>
            </section>
          )}
        </>
      )}

      {dialog && (
        <EntryDialog
          open
          editing={dialog.editing}
          entries={list.items}
          onClose={() => setDialog(null)}
          onSaved={() => void list.reload()}
        />
      )}
      <ConfirmDialog
        open={toDelete !== null}
        title={t("dictionary.delete.title", { count: toDelete?.length ?? 0 })}
        description={t("dictionary.delete.body")}
        confirmLabel={t("dictionary.delete.confirm", { count: toDelete?.length ?? 0 })}
        busy={busy}
        onClose={() => setToDelete(null)}
        onConfirm={async () => {
          if (!toDelete) return;
          setBusy(true);
          try {
            await dictionaryDelete(toDelete);
            setSelected(new Set());
            await list.reload();
          } catch (e) {
            console.error("Failed to delete entries:", e);
            notify({ title: t("dictionary.errors.delete"), detail: errorDetail(e) });
          } finally {
            setBusy(false);
            setToDelete(null);
          }
        }}
      />
    </div>
  );
};
