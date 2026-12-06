import React, { useEffect, useId, useRef } from "react";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import { IconButton } from "./Button";

interface DialogProps {
  open: boolean;
  onClose: () => void;
  title: string;
  /** Une phrase sous le titre. */
  description?: React.ReactNode;
  children?: React.ReactNode;
  /** Les boutons en bas, alignés à droite. */
  footer?: React.ReactNode;
  /** Largeur en px ; le dialogue ne dépasse jamais la fenêtre. */
  width?: number;
  /** Masque visuellement le titre (la fenêtre des réglages dessine le sien). */
  bare?: boolean;
  className?: string;
}

/**
 * Fenêtre modale sur le <dialog> natif : le focus y reste piégé et Échap la ferme
 * sans code en plus, le reste de la page est inerte. Le focus revient où il était.
 */
export const Dialog: React.FC<DialogProps> = ({
  open,
  onClose,
  title,
  description,
  children,
  footer,
  width = 480,
  bare = false,
  className = "",
}) => {
  const { t } = useTranslation();
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  const descriptionId = useId();
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (open && !dialog.open) {
      const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      dialog.showModal();
      return () => {
        if (dialog.open) dialog.close();
        previous?.focus({ preventScroll: true });
      };
    }
  }, [open]);

  if (!open) return null;

  return (
    <dialog
      ref={ref}
      aria-labelledby={titleId}
      aria-describedby={description ? descriptionId : undefined}
      className={`ubd-dialog ${className}`}
      style={{ width }}
      onCancel={(e) => {
        e.preventDefault();
        onCloseRef.current();
      }}
      onMouseDown={(e) => {
        // Un clic sur le voile (la boîte du dialogue elle-même, hors de son contenu) la ferme.
        if (e.target === ref.current) onCloseRef.current();
      }}
    >
      {bare ? (
        <>
          <h2 id={titleId} className="sr-only">
            {title}
          </h2>
          {children}
        </>
      ) : (
        <div className="flex max-h-[calc(100vh-48px)] flex-col">
          <header className="flex items-start justify-between gap-u4 px-u7 pt-u7 pb-u4">
            <div className="min-w-0">
              <h2 id={titleId} className="ubd-section-title">
                {title}
              </h2>
              {description && (
                <p id={descriptionId} className="mt-u1 text-muted">
                  {description}
                </p>
              )}
            </div>
            <IconButton label={t("common.close")} onClick={onClose} className="-me-u2 -mt-u1">
              <X size={18} strokeWidth={1.5} aria-hidden="true" />
            </IconButton>
          </header>
          {children && <div className="min-h-0 flex-1 overflow-y-auto px-u7 pb-u5">{children}</div>}
          {footer && (
            <footer className="flex items-center justify-end gap-u3 border-t border-line px-u7 py-u4">
              {footer}
            </footer>
          )}
        </div>
      )}
    </dialog>
  );
};

interface ConfirmDialogProps {
  open: boolean;
  title: string;
  description?: React.ReactNode;
  confirmLabel: string;
  onConfirm: () => void | Promise<void>;
  onClose: () => void;
  busy?: boolean;
  children?: React.ReactNode;
  confirmDisabled?: boolean;
}

/** "Tu es sûr ?" pour tout ce qui ne peut pas être annulé. */
export const ConfirmDialog: React.FC<ConfirmDialogProps> = ({
  open,
  title,
  description,
  confirmLabel,
  onConfirm,
  onClose,
  busy = false,
  children,
  confirmDisabled = false,
}) => {
  const { t } = useTranslation();
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={title}
      description={description}
      width={440}
      footer={
        <>
          <button type="button" className="ubd-button ubd-button--quiet" onClick={onClose} disabled={busy}>
            {t("common.cancel")}
          </button>
          <button
            type="button"
            className="ubd-button ubd-button--danger"
            onClick={() => void onConfirm()}
            disabled={busy || confirmDisabled}
            autoFocus={!children}
          >
            {confirmLabel}
          </button>
        </>
      }
    >
      {children}
    </Dialog>
  );
};
