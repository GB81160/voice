import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { save } from "@tauri-apps/plugin-dialog";
import { Button } from "@/components/ui/Button";
import { ConfirmDialog, Dialog } from "@/components/ui/Dialog";
import { TextField } from "@/components/ui/TextField";
import { errorDetail } from "@/lib/api/invoke";
import {
  meetingDelete,
  meetingDeleteAudio,
  meetingExportMarkdown,
  meetingRename,
  type MeetingInfo,
} from "@/lib/api/meetings";
import { notify } from "@/stores/noticeStore";
import { exportFileName } from "./logic";

const RenameDialog: React.FC<{
  meeting: MeetingInfo;
  onClose: () => void;
  onRenamed: (title: string) => void;
}> = ({ meeting, onClose, onRenamed }) => {
  const { t } = useTranslation();
  const [title, setTitle] = useState(meeting.title);
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const empty = !title.trim();

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setTouched(true);
    if (empty) return;
    setBusy(true);
    try {
      await meetingRename(meeting.id, title.trim());
      onRenamed(title.trim());
      onClose();
    } catch (err) {
      console.error("Failed to rename a meeting:", err);
      notify({ title: t("meetings.errors.rename"), detail: errorDetail(err) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open onClose={onClose} title={t("meetings.rename.title")} width={460}>
      <form className="flex flex-col gap-u5" onSubmit={submit} noValidate>
        <TextField
          label={t("meetings.rename.label")}
          value={title}
          onChange={setTitle}
          maxLength={120}
          autoFocus
          error={touched && empty ? t("meetings.rename.empty") : null}
        />
        <div className="flex justify-end gap-u3 border-t border-line pt-u4">
          <Button variant="quiet" onClick={onClose} disabled={busy}>
            {t("common.cancel")}
          </Button>
          <Button variant="primary" type="submit" disabled={busy}>
            {t("meetings.rename.confirm")}
          </Button>
        </div>
      </form>
    </Dialog>
  );
};

type Pending = { kind: "rename" | "delete" | "deleteAudio"; meeting: MeetingInfo } | null;

export interface MeetingActions {
  rename: (meeting: MeetingInfo) => void;
  remove: (meeting: MeetingInfo) => void;
  removeAudio: (meeting: MeetingInfo) => void;
  exportMarkdown: (meeting: MeetingInfo) => Promise<void>;
  /** Les dialogues, à afficher une seule fois dans l'écran. */
  dialogs: React.ReactNode;
}

/**
 * Renommer, supprimer, supprimer l'audio (chaque action confirmée d'abord) et exporter.
 * Les callbacks permettent à l'écran de se mettre à jour sans attendre `meetings-updated`.
 */
export const useMeetingActions = (handlers: {
  onRenamed?: (id: number, title: string) => void;
  onDeleted?: (id: number) => void;
  onAudioDeleted?: (id: number) => void;
}): MeetingActions => {
  const { t } = useTranslation();
  const [pending, setPending] = useState<Pending>(null);
  const [busy, setBusy] = useState(false);
  const close = () => setPending(null);

  const confirm = async () => {
    if (!pending) return;
    const { kind, meeting } = pending;
    setBusy(true);
    try {
      if (kind === "delete") {
        await meetingDelete(meeting.id);
        handlers.onDeleted?.(meeting.id);
      } else {
        await meetingDeleteAudio(meeting.id);
        handlers.onAudioDeleted?.(meeting.id);
      }
    } catch (err) {
      console.error("Failed to delete a meeting or its audio:", err);
      notify({
        title: kind === "delete" ? t("meetings.errors.delete") : t("meetings.errors.deleteAudio"),
        detail: errorDetail(err),
      });
    } finally {
      setBusy(false);
      setPending(null);
    }
  };

  const exportMarkdown = async (meeting: MeetingInfo) => {
    try {
      const path = await save({
        defaultPath: exportFileName(meeting.title, t("meetings.export.fallbackName")),
        filters: [{ name: t("meetings.export.filter"), extensions: ["md"] }],
      });
      if (!path) return;
      await meetingExportMarkdown(meeting.id, path);
    } catch (err) {
      console.error("Failed to export a meeting:", err);
      notify({ title: t("meetings.errors.export"), detail: errorDetail(err) });
    }
  };

  const dialogs = (
    <>
      {pending?.kind === "rename" && (
        <RenameDialog
          meeting={pending.meeting}
          onClose={close}
          onRenamed={(title) => handlers.onRenamed?.(pending.meeting.id, title)}
        />
      )}
      <ConfirmDialog
        open={pending?.kind === "delete"}
        title={t("meetings.delete.title")}
        description={t("meetings.delete.body")}
        confirmLabel={t("meetings.delete.confirm")}
        busy={busy}
        onClose={close}
        onConfirm={confirm}
      />
      <ConfirmDialog
        open={pending?.kind === "deleteAudio"}
        title={t("meetings.deleteAudio.title")}
        description={t("meetings.deleteAudio.body")}
        confirmLabel={t("meetings.deleteAudio.confirm")}
        busy={busy}
        onClose={close}
        onConfirm={confirm}
      />
    </>
  );

  return {
    rename: (meeting) => setPending({ kind: "rename", meeting }),
    remove: (meeting) => setPending({ kind: "delete", meeting }),
    removeAudio: (meeting) => setPending({ kind: "deleteAudio", meeting }),
    exportMarkdown,
    dialogs,
  };
};
