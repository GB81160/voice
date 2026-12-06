import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, Download, Sparkles, X } from "lucide-react";
import { commands, type LlmModelInfo, type LlmStatus } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { Badge, Card, ProgressBar } from "@/components/ui/Card";
import { llmDownloadStateOf } from "@/lib/models/downloadState";
import { formatBytes } from "@/lib/utils/format";
import { notify } from "@/stores/noticeStore";
import { useModelStore } from "@/stores/modelStore";
import { DownloadProgressText } from "./DownloadProgressText";
import { formatGb, llmFacts, sortLlmModels } from "./llmModels";

/** La fréquence de relecture de l'état pendant le chargement du modèle. */
const STARTING_POLL_MS = 2000;
const icon16 = { size: 16, strokeWidth: 1.5, "aria-hidden": true } as const;

const StatusBadge: React.FC<{ status: LlmStatus | null }> = ({ status }) => {
  const { t } = useTranslation();
  switch (status?.state) {
    case "ready":
      return <Badge tone="success">{t("models.llm.state.ready")}</Badge>;
    case "starting":
      return <Badge tone="accent">{t("models.llm.state.starting")}</Badge>;
    case "error":
      return <Badge tone="danger">{t("models.llm.state.error")}</Badge>;
    default:
      return <Badge>{t("models.llm.state.stopped")}</Badge>;
  }
};

/** Lit l'état du LLM, puis toutes les 2 s pendant son chargement. */
const useLlmStatus = (key: string | null): LlmStatus | null => {
  const [status, setStatus] = useState<LlmStatus | null>(null);
  useEffect(() => {
    let alive = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = () =>
      commands
        .llmStatus()
        .then((next) => {
          if (!alive) return;
          setStatus(next);
          if (next?.state === "starting") timer = setTimeout(read, STARTING_POLL_MS);
        })
        .catch(() => undefined);
    void read();
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [key]);
  return status;
};

const LlmRow: React.FC<{ model: LlmModelInfo }> = ({ model }) => {
  const { t } = useTranslation();
  const store = useModelStore();
  const state = llmDownloadStateOf(store, model.id);
  const size = formatBytes(model.sizeBytes);
  const resumable = state.state === "none" && model.partialBytes > 0;

  const select = async () => {
    const problem = await store.selectLlm(model.id);
    if (problem) notify({ title: t("models.errors.select", { name: model.name }), detail: problem });
  };

  const facts = llmFacts(model.id);

  return (
    <li className={`flex flex-col gap-u3 px-u7 py-u4 ${model.selected ? "bg-accent-soft" : ""}`}>
      <div className="flex flex-wrap items-center gap-u4">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-u2">
            <p className="font-semibold text-ink">{model.name}</p>
            <Badge tone={facts.role === "recommended" ? "accent" : "neutral"}>
              {t(`models.llm.roles.${facts.role}.badge`)}
            </Badge>
          </div>
          <p className="mt-[2px] max-w-[620px] text-ink">{t(`models.llm.roles.${facts.role}.line`)}</p>
          <p className="mt-[2px] text-[12px] text-muted tabular-nums">
            {facts.vramGb > 0
              ? t("models.llm.facts", { size, vram: formatGb(facts.vramGb) })
              : size}
          </p>
        </div>
        {model.selected && state.state === "ready" && <Badge tone="success">{t("models.state.active")}</Badge>}
        {model.selected && state.state !== "ready" && (
          <Badge tone="warning">{t("models.llm.selectedMissing")}</Badge>
        )}
        {state.state === "ready" && !model.selected && (
          <Button small icon={<Check {...icon16} />} onClick={() => void select()}>
            {t("models.actions.use")}
          </Button>
        )}
        {state.state === "none" && (
          <Button small icon={<Download {...icon16} />} onClick={() => void store.downloadLlm(model.id)}>
            {resumable ? t("models.llm.resume") : t("models.actions.download", { size })}
          </Button>
        )}
        {state.state === "downloading" && (
          <Button
            small
            variant="quiet"
            icon={<X {...icon16} />}
            onClick={() =>
              void store.cancelLlmDownload(model.id).then((ok) => {
                if (!ok) notify({ title: t("models.errors.cancel", { name: model.name }) });
              })
            }
          >
            {t("models.actions.cancel")}
          </Button>
        )}
        {state.state === "checking" && <Badge>{t("models.state.checking")}</Badge>}
      </div>
      {state.state === "downloading" && (
        <>
          <ProgressBar value={state.progress} label={t("onboarding.models.progressLabel", { name: model.name })} />
          <DownloadProgressText state={state} className="text-[12px]" />
        </>
      )}
    </li>
  );
};

/**
 * Les modèles de nettoyage et du mode Commande : télécharger, choisir, voir si
 * celui choisi tourne. Leurs téléchargements sont tenus à part de ceux des modèles
 * de transcription dans le store des modèles.
 */
export const LlmSection: React.FC = () => {
  const { t } = useTranslation();
  const models = useModelStore((s) => s.llmModels);
  const loaded = useModelStore((s) => s.llmLoaded);
  const selected = models.find((m) => m.selected)?.id ?? null;
  const status = useLlmStatus(selected);

  useEffect(() => {
    void useModelStore.getState().loadLlmModels();
  }, []);

  if (loaded && models.length === 0) {
    return (
      <Card alt className="flex items-start gap-u4 p-u7">
        <span className="flex h-[38px] w-[38px] shrink-0 items-center justify-center rounded-control bg-neutral-soft text-neutral-ink">
          <Sparkles size={18} strokeWidth={1.5} aria-hidden="true" />
        </span>
        <div className="flex-1">
          <h3 className="ubd-card-title">{t("models.llm.card")}</h3>
          <p className="mt-u1 text-muted">{t("models.llm.empty")}</p>
        </div>
      </Card>
    );
  }

  return (
    <Card className="overflow-hidden">
      <div className="flex flex-wrap items-start justify-between gap-u4 border-b border-line px-u7 py-u5">
        <div className="flex items-start gap-u4">
          <span className="flex h-[38px] w-[38px] shrink-0 items-center justify-center rounded-control bg-accent-soft text-ink">
            <Sparkles size={18} strokeWidth={1.5} aria-hidden="true" />
          </span>
          <div>
            <h3 className="ubd-card-title">{t("models.llm.card")}</h3>
            <p className="mt-u1 max-w-[560px] text-muted">{t("models.llm.lead")}</p>
          </div>
        </div>
        {selected && (
          <div className="flex flex-col items-end gap-u1" aria-live="polite">
            <StatusBadge status={status} />
            {status?.state === "error" && status.message && (
              <p className="max-w-[260px] text-end text-[12px] text-danger-ink">{status.message}</p>
            )}
          </div>
        )}
      </div>
      {!loaded ? (
        <p className="px-u7 py-u5 text-muted">{t("common.loading")}</p>
      ) : (
        <ul className="divide-y divide-line" aria-label={t("models.llm.legend")}>
          {sortLlmModels(models).map((model) => (
            <LlmRow key={model.id} model={model} />
          ))}
        </ul>
      )}
    </Card>
  );
};
