import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import type { NoticeLevel } from "@/bindings";
import { NoticeBadgeIcon } from "@/components/icons/NoticeBadgeIcon";
import { noticeDisplay } from "@/lib/notices";
import { type LocalNotice, useNoticeStore } from "@/stores/noticeStore";

// Plus long qu'un toast habituel : un avis peut porter une erreur brute qui mérite d'être lue.
const TOAST_MS = 8000;

interface NoticeRowProps {
  level: NoticeLevel;
  title: string;
  explanation?: string;
  detail?: string | null;
  action?: LocalNotice["action"];
  onDismiss: () => void;
}

const NoticeRow: React.FC<NoticeRowProps> = ({
  level,
  title,
  explanation,
  detail,
  action,
  onDismiss,
}) => {
  const { t } = useTranslation();
  const color = level === "error" ? "text-danger" : "text-warning";

  return (
    <div className="flex items-start gap-u3 px-u4 py-u3">
      <NoticeBadgeIcon className={`mt-[3px] h-3.5 w-3.5 shrink-0 ${color}`} />
      <div className="min-w-0 flex-1 select-text break-words">
        <p className="font-semibold text-ink">{title}</p>
        {explanation && <p className="mt-0.5">{explanation}</p>}
        {detail && <p className="mt-0.5 text-muted">{detail}</p>}
        {action && (
          <button
            type="button"
            onClick={action.onClick}
            className="mt-1 cursor-pointer rounded-[4px] font-semibold text-ink underline underline-offset-2"
          >
            {action.label}
          </button>
        )}
      </div>
      <button
        type="button"
        aria-label={t("common.close")}
        onClick={onDismiss}
        className="ubd-icon-button -me-1 -mt-1 h-[28px] w-[28px] shrink-0"
      >
        <X size={14} strokeWidth={1.5} aria-hidden="true" />
      </button>
    </div>
  );
};

const NoticeCard: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const toasts = useNoticeStore((s) => s.toasts);
  const panelOpen = useNoticeStore((s) => s.panelOpen);
  const footerShown = useNoticeStore((s) => s.footerShown);
  const hide = useNoticeStore((s) => s.hide);
  const [hovered, setHovered] = useState(false);

  // `toasts` change à chaque nouvel avis, ce qui relance le délai.
  useEffect(() => {
    if (panelOpen || hovered) return;
    const timer = setTimeout(hide, TOAST_MS);
    return () => clearTimeout(timer);
  }, [panelOpen, hovered, toasts, hide]);

  // Seule la liste ouverte se ferme ainsi. Un toast se termine tout seul, et les dialogues
  // et la capture de raccourci ont leur propre usage d'Échap.
  useEffect(() => {
    if (!panelOpen) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") hide();
    };
    const handleClickOutside = (event: MouseEvent) => {
      if (!(event.target as Element).closest("[data-notices]")) hide();
    };
    document.addEventListener("keydown", handleKeyDown);
    document.addEventListener("mousedown", handleClickOutside);
    return () => {
      document.removeEventListener("keydown", handleKeyDown);
      document.removeEventListener("mousedown", handleClickOutside);
    };
  }, [panelOpen, hide]);

  // Au-dessus des dialogues. Le premier lancement n'a pas de pied de page, et son bouton
  // Continuer occupe la place de la carte : elle s'y place donc sous la barre du haut de la fenêtre.
  const position = footerShown ? "bottom-4" : "top-4";

  return (
    <div
      data-notices
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      className={`ubd-card fixed ${position} end-4 z-[60] max-h-[60vh] w-80 divide-y divide-line overflow-y-auto text-muted`}
    >
      {children}
    </div>
  );
};

/**
 * Le seul endroit où les messages s'affichent. Monté hors des écrans de l'app, il
 * marche aussi pendant le premier lancement, et un toast s'ouvre sur place en panneau :
 * c'est une seule et même carte, qui montre une partie des avis ou tous.
 */
export const NoticePanel: React.FC = () => {
  const { t } = useTranslation();
  const notices = useNoticeStore((s) => s.notices);
  const local = useNoticeStore((s) => s.local);
  const toasts = useNoticeStore((s) => s.toasts);
  const panelOpen = useNoticeStore((s) => s.panelOpen);
  const dismiss = useNoticeStore((s) => s.dismiss);
  const clearLocal = useNoticeStore((s) => s.clearLocal);

  const isShown = (id: string) => panelOpen || toasts.includes(id);
  const rows: (NoticeRowProps & { id: string })[] = [
    ...local
      .filter((notice) => isShown(notice.id))
      .map(({ id, level, title, detail, action }) => ({
        id,
        level,
        title,
        detail,
        action,
        onDismiss: () => clearLocal(id),
      })),
    ...notices
      .filter((notice) => isShown(notice.source))
      .map((notice) => {
        const { title, explanation } = noticeDisplay(notice.code);
        return {
          id: notice.source,
          level: notice.level,
          title: t(title),
          explanation: explanation?.(t),
          detail: notice.detail,
          onDismiss: () => dismiss(notice),
        };
      }),
  ];

  return (
    <>
      {/* Toujours monté : un lecteur d'écran n'annonce que les changements d'une
          région live déjà présente. Nouveaux toasts seulement : la liste ouverte
          se parcourt, elle ne se lit pas à voix haute. */}
      <div role="status" aria-atomic="true" className="sr-only">
        {rows
          .filter(({ id }) => toasts.includes(id))
          .flatMap(({ title, explanation, detail }) => [
            title,
            explanation,
            detail,
          ])
          .filter(Boolean)
          .map((line, index) => (
            <p key={index}>{line}</p>
          ))}
      </div>
      {rows.length > 0 && (
        <NoticeCard>
          {rows.map(({ id, ...row }) => (
            <NoticeRow key={id} {...row} />
          ))}
        </NoticeCard>
      )}
    </>
  );
};
