import React from "react";
import { useTranslation } from "react-i18next";
import { Cpu } from "lucide-react";
import { PageHeader } from "@/components/layout/PageHeader";
import { Card } from "@/components/ui/Card";
import { LlmSection } from "@/features/models/LlmSection";
import { ModelCard } from "@/features/models/ModelCard";
import { VOICE_MODELS } from "@/features/models/voiceModels";
import { useModelStore } from "@/stores/modelStore";

/** Les trois modèles de transcription en cartes, puis les modèles de nettoyage. */
export const ModelsScreen: React.FC = () => {
  const { t } = useTranslation();
  const current = useModelStore((s) => s.currentModel);
  const currentInfo = useModelStore((s) => s.models.find((m) => m.id === s.currentModel));
  return (
    <div className="flex flex-col gap-u7">
      <PageHeader title={t("models.title")} lead={t("models.lead")} />

      <Card className="flex flex-wrap items-center justify-between gap-u4 px-u7 py-u5">
        <div className="flex items-center gap-u4">
          <span className="flex h-[38px] w-[38px] items-center justify-center rounded-control bg-accent text-ink">
            <Cpu size={18} strokeWidth={1.5} aria-hidden="true" />
          </span>
          <div>
            <p className="ubd-eyebrow">{t("models.current.eyebrow")}</p>
            <p className="font-semibold text-ink">{current ? (currentInfo?.name ?? current) : t("models.current.none")}</p>
          </div>
        </div>
        <p className="max-w-[360px] text-muted">{t("models.current.local")}</p>
      </Card>

      <section aria-labelledby="models-asr" className="flex flex-col gap-u4">
        <div>
          <h2 id="models-asr" className="ubd-section-title">
            {t("models.asr.title")}
          </h2>
          <p className="mt-u1 text-muted">{t("models.asr.note")}</p>
        </div>
        <div className="grid grid-cols-1 gap-u5 lg:grid-cols-3">
          {VOICE_MODELS.map((model) => (
            <ModelCard key={model.catalogId} model={model} />
          ))}
        </div>
      </section>

      <section aria-labelledby="models-llm" className="flex flex-col gap-u4">
        <h2 id="models-llm" className="ubd-section-title">
          {t("models.llm.title")}
        </h2>
        <LlmSection />
      </section>
    </div>
  );
};
