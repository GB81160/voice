import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import Markdown from "react-markdown";
import { Ellipsis, NotebookPen, Plus, SearchX, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Card";
import { ConfirmDialog } from "@/components/ui/Dialog";
import { EmptyState } from "@/components/ui/EmptyState";
import { Menu } from "@/components/ui/Menu";
import { SearchField } from "@/components/ui/SearchField";
import { CopyButton } from "@/features/history/CopyButton";
import { previewFromBody, titleFromBody, upsertNote, sortNotes, type SaveStatus } from "@/features/notes/logic";
import { ApiError, errorDetail, toDate } from "@/lib/api/invoke";
import { noteCreate, noteDelete, noteList, noteSave } from "@/lib/api/notes";
import type { Note } from "@/lib/api/types";
import { filterItems } from "@/lib/collection/collection";
import { notify } from "@/stores/noticeStore";

const SAVE_DELAY_MS = 600;
const icon16 = { size: 16, strokeWidth: 1.5, "aria-hidden": true } as const;

const shortDate = new Intl.DateTimeFormat("fr-FR", { day: "numeric", month: "short" });
const timeOnly = new Intl.DateTimeFormat("fr-FR", { hour: "2-digit", minute: "2-digit" });
const whenLabel = (date: Date) =>
  date.toDateString() === new Date().toDateString() ? timeOnly.format(date) : shortDate.format(date);

export const NotesScreen: React.FC = () => {
  const { t } = useTranslation();
  const [notes, setNotes] = useState<Note[]>([]);
  const [loading, setLoading] = useState(true);
  const [problem, setProblem] = useState<"missing" | "failed" | null>(null);
  const [query, setQuery] = useState("");
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [body, setBody] = useState("");
  const [status, setStatus] = useState<SaveStatus>("idle");
  const [mode, setMode] = useState<"write" | "preview">("write");
  const [askDelete, setAskDelete] = useState(false);
  const editor = useRef<HTMLTextAreaElement>(null);
  const pending = useRef<{ id: number; body: string } | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>();

  const load = useCallback(() => {
    noteList(null)
      .then((list) => {
        const sorted = sortNotes(list);
        setNotes(sorted);
        setProblem(null);
        setSelectedId((current) => current ?? sorted[0]?.id ?? null);
      })
      .catch((e: unknown) => {
        console.error("Failed to load notes:", e);
        setProblem(e instanceof ApiError && e.missing ? "missing" : "failed");
      })
      .finally(() => setLoading(false));
  }, []);
  useEffect(load, [load]);

  const selected = notes.find((n) => n.id === selectedId) ?? null;

  // Ouvrir une note charge son texte dans l'éditeur.
  useEffect(() => {
    setBody(selected?.body ?? "");
    setStatus("idle");
    // Seulement quand une autre note s'ouvre, pas à chaque enregistrement : `selected` est laissé de côté.
  }, [selectedId]);

  const flush = useCallback(async () => {
    clearTimeout(timer.current);
    const save = pending.current;
    if (!save) return;
    pending.current = null;
    setStatus("saving");
    try {
      const saved = await noteSave(save.id, save.body);
      setNotes((list) => upsertNote(list, saved));
      setStatus(pending.current ? "pending" : "saved");
    } catch (e) {
      console.error("Failed to save a note:", e);
      setStatus("failed");
    }
  }, []);

  // Enregistre ce qui est tapé quand on quitte l'écran.
  useEffect(() => () => void flush(), [flush]);

  const edit = (next: string) => {
    if (selectedId === null) return;
    setBody(next);
    pending.current = { id: selectedId, body: next };
    setStatus("pending");
    clearTimeout(timer.current);
    timer.current = setTimeout(() => void flush(), SAVE_DELAY_MS);
  };

  const open = async (id: number) => {
    await flush();
    setSelectedId(id);
    setMode("write");
  };

  const create = async () => {
    await flush();
    try {
      const note = await noteCreate();
      setNotes((list) => upsertNote(list, note));
      setSelectedId(note.id);
      setMode("write");
      setQuery("");
      requestAnimationFrame(() => editor.current?.focus());
    } catch (e) {
      console.error("Failed to create a note:", e);
      notify({ title: t("notes.errors.create"), detail: errorDetail(e) });
    }
  };

  const remove = async () => {
    if (selectedId === null) return;
    pending.current = null;
    clearTimeout(timer.current);
    try {
      await noteDelete(selectedId);
      const rest = notes.filter((n) => n.id !== selectedId);
      setNotes(rest);
      setSelectedId(rest[0]?.id ?? null);
    } catch (e) {
      console.error("Failed to delete a note:", e);
      notify({ title: t("notes.errors.delete"), detail: errorDetail(e) });
    } finally {
      setAskDelete(false);
    }
  };

  const shown = useMemo(() => filterItems(notes, query, (n) => [n.title, n.body]), [notes, query]);

  if (loading) return <p className="text-muted">{t("common.loading")}</p>;

  if (problem) {
    return (
      <div className="flex flex-col gap-u6">
        <h1 className="ubd-page-title">{t("notes.title")}</h1>
        <Notice tone="danger">
          <p className="font-semibold">{problem === "missing" ? t("common.unavailableTitle") : t("notes.errors.load")}</p>
          <p className="mt-[2px]">{problem === "missing" ? t("common.unavailableBody") : t("common.retryHint")}</p>
          <Button small className="mt-u3" onClick={load}>
            {t("common.retry")}
          </Button>
        </Notice>
      </div>
    );
  }

  if (notes.length === 0) {
    return (
      <div className="flex flex-col gap-u6">
        <header>
          <h1 className="ubd-page-title">{t("notes.title")}</h1>
          <p className="ubd-lead mt-u2">{t("notes.lead")}</p>
        </header>
        <EmptyState
          icon={<NotebookPen size={22} strokeWidth={1.5} aria-hidden="true" />}
          title={t("notes.empty.title")}
          actions={
            <Button variant="primary" icon={<Plus {...icon16} />} onClick={() => void create()}>
              {t("notes.new")}
            </Button>
          }
        >
          {t("notes.empty.body")}
        </EmptyState>
      </div>
    );
  }

  const title = titleFromBody(body) || t("notes.untitled");

  return (
    <div className="flex h-full min-h-[560px] flex-col gap-u5">
      <header className="flex flex-wrap items-end justify-between gap-u4">
        <div>
          <h1 className="ubd-page-title">{t("notes.title")}</h1>
          <p className="ubd-lead mt-u2">{t("notes.lead")}</p>
        </div>
        <Button variant="primary" icon={<Plus {...icon16} />} onClick={() => void create()}>
          {t("notes.new")}
        </Button>
      </header>

      <div className="grid min-h-0 flex-1 grid-cols-[260px_minmax(0,1fr)] gap-u5">
        <aside className="ubd-card flex min-h-0 flex-col overflow-hidden" aria-label={t("notes.listLabel")}>
          <div className="border-b border-line p-u4">
            <SearchField value={query} onChange={setQuery} label={t("notes.search.label")} placeholder={t("notes.search.placeholder")} />
          </div>
          <p className="ubd-eyebrow px-u5 pt-u4 pb-u2">{t("notes.recent")}</p>
          {shown.length === 0 ? (
            <div className="flex flex-col items-center gap-u2 px-u5 py-u6 text-center text-muted">
              <SearchX size={20} strokeWidth={1.5} aria-hidden="true" />
              <p>{t("notes.search.none")}</p>
            </div>
          ) : (
            <ul className="min-h-0 flex-1 overflow-y-auto px-u2 pb-u3">
              {shown.map((note) => {
                const active = note.id === selectedId;
                const noteTitle = (active ? titleFromBody(body) : note.title || titleFromBody(note.body)) || t("notes.untitled");
                const preview = previewFromBody(active ? body : note.body);
                return (
                  <li key={note.id}>
                    <button
                      type="button"
                      aria-current={active ? "true" : undefined}
                      onClick={() => void open(note.id)}
                      className={`flex w-full flex-col gap-[2px] rounded-control px-u3 py-u3 text-start ${
                        active ? "bg-accent-soft shadow-[inset_3px_0_0_var(--ubd-accent-line)]" : "hover:bg-paper-alt"
                      }`}
                    >
                      <span className="flex items-baseline justify-between gap-u2">
                        <span className="truncate font-semibold text-ink">{noteTitle}</span>
                        <span className="shrink-0 text-[11px] text-muted">{whenLabel(toDate(note.updatedAt))}</span>
                      </span>
                      <span className="truncate text-muted">{preview || t("notes.noPreview")}</span>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </aside>

        {selected ? (
          <section className="ubd-card flex min-h-0 flex-col overflow-hidden" aria-label={title}>
            <div className="flex flex-wrap items-center justify-between gap-u3 border-b border-line px-u5 py-u3">
              <div role="group" aria-label={t("notes.mode.label")} className="flex gap-[3px] rounded-control bg-paper-alt p-[3px]">
                {(["write", "preview"] as const).map((m) => (
                  <button
                    key={m}
                    type="button"
                    aria-pressed={mode === m}
                    onClick={() => setMode(m)}
                    className={`rounded-[6px] px-u3 py-[5px] text-[12px] font-semibold ${
                      mode === m ? "bg-paper text-ink shadow-[inset_0_0_0_1px_var(--ubd-accent-line)]" : "text-muted hover:text-ink"
                    }`}
                  >
                    {t(`notes.mode.${m}`)}
                  </button>
                ))}
              </div>
              <div className="flex items-center gap-u3">
                <span className="text-[12px] text-muted" role="status">
                  {status === "idle" ? "" : t(`notes.status.${status}`)}
                </span>
                <CopyButton text={body} withText />
                <Menu
                  label={t("notes.more")}
                  items={[{ label: t("notes.delete.action"), icon: <Trash2 {...icon16} />, danger: true, onSelect: () => setAskDelete(true) }]}
                  trigger={(props) => (
                    <button type="button" {...props} aria-label={t("notes.more")} title={t("notes.more")} className="ubd-icon-button">
                      <Ellipsis {...icon16} />
                    </button>
                  )}
                />
              </div>
            </div>
            {mode === "write" ? (
              <>
                <label htmlFor="note-editor" className="sr-only">
                  {t("notes.editorLabel")}
                </label>
                <textarea
                  id="note-editor"
                  ref={editor}
                  value={body}
                  onChange={(e) => edit(e.target.value)}
                  onBlur={() => void flush()}
                  placeholder={t("notes.placeholder")}
                  className="min-h-0 flex-1 resize-none bg-paper px-u7 py-u6 text-[14px] leading-[1.7] text-ink placeholder:text-muted focus:outline-none focus-visible:outline-2 focus-visible:outline-offset-[-3px] focus-visible:outline-focus"
                />
              </>
            ) : (
              <div className="ubd-prose min-h-0 flex-1 select-text overflow-y-auto px-u7 py-u6">
                {body.trim() ? <Markdown>{body}</Markdown> : <p className="text-muted">{t("notes.emptyPreview")}</p>}
              </div>
            )}
            <p className="border-t border-line px-u5 py-u2 text-[11px] text-muted">{t("notes.markdownHint")}</p>
          </section>
        ) : (
          <div className="ubd-card-alt flex items-center justify-center p-u7 text-muted">{t("notes.pick")}</div>
        )}
      </div>

      <ConfirmDialog
        open={askDelete}
        title={t("notes.delete.title")}
        description={t("notes.delete.body", { title })}
        confirmLabel={t("notes.delete.confirm")}
        onClose={() => setAskDelete(false)}
        onConfirm={remove}
      />
    </div>
  );
};
