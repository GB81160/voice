import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { ClipboardCopy, Ellipsis, Eye, EyeOff, Trash2 } from "lucide-react";
import { ConfirmDialog } from "@/components/ui/Dialog";
import { Menu } from "@/components/ui/Menu";
import { toDate } from "@/lib/api/invoke";
import type { HistoryItem } from "@/lib/api/types";
import { copyToClipboard } from "@/lib/clipboard";
import { notify } from "@/stores/noticeStore";
import { CopyButton } from "./CopyButton";
import { groupByDay, longDay, relativeDay } from "./grouping";
import { displayAppName } from "./appName";

const timeFormat = new Intl.DateTimeFormat("fr-FR", { hour: "2-digit", minute: "2-digit" });

/** "Aujourd'hui", "Hier" ou "Mardi 1 décembre". */
export const useDayLabel = () => {
  const { t } = useTranslation();
  return (date: Date) => {
    const relative = relativeDay(date);
    return relative ? t(`history.days.${relative}`) : longDay(date);
  };
};

/** Le texte avec chaque occurrence de `query` surlignée. */
const Highlighted: React.FC<{ text: string; query?: string }> = ({ text, query }) => {
  const q = query?.trim();
  if (!q) return <>{text}</>;
  const lower = text.toLocaleLowerCase("fr");
  const needle = q.toLocaleLowerCase("fr");
  const parts: React.ReactNode[] = [];
  let from = 0;
  for (let at = lower.indexOf(needle); at !== -1; at = lower.indexOf(needle, from)) {
    parts.push(text.slice(from, at));
    parts.push(
      <mark key={at} className="ubd-mark">
        {text.slice(at, at + q.length)}
      </mark>,
    );
    from = at + q.length;
  }
  parts.push(text.slice(from));
  return <>{parts}</>;
};

const iconProps = { size: 16, strokeWidth: 1.5, "aria-hidden": true } as const;

const DictationRow: React.FC<{
  item: HistoryItem;
  highlight?: string;
  onAskDelete: (item: HistoryItem) => void;
}> = ({ item, highlight, onAskDelete }) => {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const [showRaw, setShowRaw] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const date = toDate(item.createdAt);
  const hasRaw = !!item.rawText && item.rawText !== item.text;
  const rawId = `dictation-raw-${item.id}`;

  const appName = displayAppName(item.appName);
  return (
    <li className="ubd-row flex items-start gap-u4 px-u6 py-u4 hover:bg-paper-alt">
      <time dateTime={date.toISOString()} className="w-[44px] shrink-0 pt-[2px] text-muted tabular-nums">
        {timeFormat.format(date)}
      </time>
      <div className="min-w-0 flex-1">
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded(!expanded)}
          className="block w-full cursor-pointer rounded-[4px] text-start text-[14px] leading-[1.55] text-ink"
        >
          <span className={`select-text break-words ${expanded ? "whitespace-pre-wrap" : "line-clamp-2"}`}>
            {item.text ? <Highlighted text={item.text} query={highlight} /> : (
              <span className="text-muted">{t("history.emptyEntry")}</span>
            )}
          </span>
        </button>
        {appName && <p className="mt-u1 text-[11px] font-medium text-muted">{appName}</p>}
        {showRaw && (
          <div id={rawId} className="mt-u3 rounded-control border border-line bg-paper-alt px-u4 py-u3">
            <p className="ubd-eyebrow">{t("history.raw.title")}</p>
            <p className="mt-u1 select-text whitespace-pre-wrap break-words text-ink">{item.rawText}</p>
          </div>
        )}
      </div>
      <div className="ubd-reveal -my-[4px] flex shrink-0 items-center gap-[2px]" data-open={menuOpen}>
        {item.text && <CopyButton text={item.text} />}
        <Menu
          label={t("history.actions.label")}
          onOpenChange={setMenuOpen}
          items={[
            ...(hasRaw
              ? [
                  {
                    label: showRaw ? t("history.raw.hide") : t("history.raw.show"),
                    icon: showRaw ? <EyeOff {...iconProps} /> : <Eye {...iconProps} />,
                    onSelect: () => setShowRaw(!showRaw),
                  },
                  {
                    label: t("history.raw.copy"),
                    icon: <ClipboardCopy {...iconProps} />,
                    onSelect: () =>
                      void copyToClipboard(item.rawText).then(
                        (ok) => !ok && notify({ title: t("common.copyFailed") }),
                      ),
                  },
                ]
              : []),
            {
              label: t("history.actions.delete"),
              icon: <Trash2 {...iconProps} />,
              danger: true,
              onSelect: () => onAskDelete(item),
            },
          ]}
          trigger={(props) => (
            <button
              type="button"
              {...props}
              aria-label={t("history.actions.more")}
              title={t("history.actions.more")}
              className="ubd-icon-button"
            >
              <Ellipsis {...iconProps} />
            </button>
          )}
        />
      </div>
    </li>
  );
};

/** Les dictées groupées par jour, chacune avec copie, version brute et suppression. */
export const DictationList: React.FC<{
  items: HistoryItem[];
  highlight?: string;
  onDelete: (id: number) => Promise<boolean>;
}> = ({ items, highlight, onDelete }) => {
  const { t } = useTranslation();
  const dayLabel = useDayLabel();
  const [pending, setPending] = useState<HistoryItem | null>(null);
  const [busy, setBusy] = useState(false);

  return (
    <div className="flex flex-col gap-u6">
      {groupByDay(items).map((group) => {
        const headingId = `day-${group.key}`;
        return (
          <section key={group.key} aria-labelledby={headingId}>
            <h3 id={headingId} className="ubd-eyebrow mb-u3 px-[2px]">
              {dayLabel(group.date)}
            </h3>
            <ul className="ubd-card divide-y divide-line overflow-hidden">
              {group.items.map((item) => (
                <DictationRow key={item.id} item={item} highlight={highlight} onAskDelete={setPending} />
              ))}
            </ul>
          </section>
        );
      })}
      <ConfirmDialog
        open={pending !== null}
        title={t("history.deleteOne.title")}
        description={t("history.deleteOne.body")}
        confirmLabel={t("history.deleteOne.confirm")}
        busy={busy}
        onClose={() => setPending(null)}
        onConfirm={async () => {
          if (!pending) return;
          setBusy(true);
          const ok = await onDelete(pending.id);
          setBusy(false);
          setPending(null);
          if (!ok) notify({ title: t("history.deleteOne.failed") });
        }}
      />
    </div>
  );
};
