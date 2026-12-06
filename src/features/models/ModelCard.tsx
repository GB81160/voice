import React from "react";
import { useTranslation } from "react-i18next";
import { Check, Download, Scale, Target, Trash2, X, Zap } from "lucide-react";
import { Button } from "@/components/ui/Button";
import { Badge, Card, ProgressBar } from "@/components/ui/Card";
import { formatModelSize } from "@/lib/utils/format";
import { useModelStore } from "@/stores/modelStore";
import { notify } from "@/stores/noticeStore";
import { findVoiceModelInfo, formatWer, modelCardState, type VoiceModel } from "./voiceModels";

/** L'état de la carte d'un modèle, lu dans le store des modèles. */
export const useModelCard = (model: VoiceModel) => {
  const info = useModelStore((s) => findVoiceModelInfo(model, s.models));
  const id = info?.id ?? "";
  const current = useModelStore((s) => s.currentModel);
  const downloading = useModelStore((s) => !!s.downloadingModels[id]);
  const verifying = useModelStore((s) => !!s.verifyingModels[id]);
  const percentage = useModelStore(
    (s) => s.downloadProgress[id]?.percentage ?? 0,
  );
  const state = modelCardState(info, current, {
    downloading,
    verifying,
    progress: percentage / 100,
  });
  return { info, state };
};

const ROLE_ICONS = { accurate: Target, balanced: Scale, fast: Zap } as const;

/** Un modèle de transcription : sa promesse, sa taille, sa précision en français et son état. */
export const ModelCard: React.FC<{ model: VoiceModel }> = ({ model }) => {
  const { t } = useTranslation();
  const { info, state } = useModelCard(model);
  const store = useModelStore.getState;
  const size = formatModelSize(info?.size_mb);
  const id = info?.id ?? "";
  const name = info?.name ?? model.catalogId;
  const titleId = `model-${model.catalogId.replace(/[^a-z0-9]+/gi, "-")}`;

  const run = async (action: () => Promise<boolean>, failKey: string) => {
    if (!(await action())) notify({ title: t(failKey, { name }) });
  };

  const badge = (() => {
    switch (state.kind) {
      case "active":
        return <Badge tone="accent">{t("models.state.active")}</Badge>;
      case "downloaded":
        return <Badge tone="success">{t("models.state.downloaded")}</Badge>;
      case "downloading":
        return <Badge>{t("models.state.downloading")}</Badge>;
      case "checking":
        return <Badge>{t("models.state.checking")}</Badge>;
      case "missing":
        return <Badge>{t("models.state.missing")}</Badge>;
      case "unavailable":
        return <Badge tone="warning">{t("models.state.unavailable")}</Badge>;
    }
  })();

  const RoleIcon = ROLE_ICONS[model.role];
  const active = state.kind === "active";

  return (
    <Card
      as="article"
      aria-labelledby={titleId}
      className={`flex flex-col gap-u5 p-u7 ${active ? "border-accent-line shadow-[inset_0_0_0_1px_var(--ubd-accent-line)]" : ""}`}
    >
      <div className="flex items-start justify-between gap-u3">
        <span className="flex h-[38px] w-[38px] shrink-0 items-center justify-center rounded-control bg-accent-soft text-ink">
          <RoleIcon size={18} strokeWidth={1.5} aria-hidden="true" />
        </span>
        <div className="flex flex-wrap justify-end gap-u2">
          {model.isDefault && <Badge>{t("models.recommended")}</Badge>}
          {badge}
        </div>
      </div>
      <div className="min-w-0">
        <h3 id={titleId} className="ubd-card-title">
          {t(`models.roles.${model.role}.title`)}
        </h3>
        <p className="mt-[2px] text-muted">{name}</p>
      </div>

      <p className="text-ink">{t(`models.roles.${model.role}.line`)}</p>

      <dl className="grid grid-cols-2 gap-u3">
        <div className="rounded-control bg-paper-alt px-u4 py-u3">
          <dt className="text-muted">{t("models.facts.errors")}</dt>
          <dd className="mt-[2px] font-semibold text-ink">{formatWer(model.werFr)}</dd>
        </div>
        <div className="rounded-control bg-paper-alt px-u4 py-u3">
          <dt className="text-muted">{t("models.facts.size")}</dt>
          <dd className="mt-[2px] font-semibold text-ink">
            {size ?? t("models.facts.sizeUnknown")}
          </dd>
        </div>
      </dl>

      {state.kind === "downloading" && (
        <ProgressBar
          value={state.progress}
          label={t("models.downloadProgress", { name })}
        />
      )}

      <div className="mt-auto flex flex-wrap items-center gap-u3">
        {state.kind === "missing" && (
          <Button
            variant={model.isDefault ? "primary" : "secondary"}
            icon={<Download size={16} strokeWidth={1.5} aria-hidden="true" />}
            onClick={() => run(() => store().downloadModel(id), "models.errors.download")}
          >
            {t("models.actions.download", { size: size ?? "" }).trim()}
          </Button>
        )}
        {state.kind === "downloading" && (
          <Button
            icon={<X size={16} strokeWidth={1.5} aria-hidden="true" />}
            onClick={() => run(() => store().cancelDownload(id), "models.errors.cancel")}
          >
            {t("models.actions.cancel")}
          </Button>
        )}
        {state.kind === "downloaded" && (
          <>
            <Button
              icon={<Check size={16} strokeWidth={1.5} aria-hidden="true" />}
              onClick={() => run(() => store().selectModel(id), "models.errors.select")}
            >
              {t("models.actions.use")}
            </Button>
            <Button
              variant="quiet"
              icon={<Trash2 size={16} strokeWidth={1.5} aria-hidden="true" />}
              onClick={() => run(() => store().deleteModel(id), "models.errors.delete")}
            >
              {t("models.actions.delete")}
            </Button>
          </>
        )}
        {state.kind === "active" && (
          <p className="text-muted">{t("models.activeLine")}</p>
        )}
      </div>
    </Card>
  );
};
