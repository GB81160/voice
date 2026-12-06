import React from "react";
import { useTranslation } from "react-i18next";
import type { DownloadState } from "@/lib/models/downloadState";
import { formatBytes } from "@/lib/utils/format";

/** "970 Mo sur 2,2 Go · 42 % · 38 Mo/s · encore 1 minute", pour un téléchargement en cours. */
export const DownloadProgressText: React.FC<{
  state: Extract<DownloadState, { state: "downloading" }>;
  className?: string;
}> = ({ state, className = "" }) => {
  const { t } = useTranslation();
  return (
    <p className={`text-muted tabular-nums ${className}`} aria-live="polite">
      {state.total > 0
        ? t("onboarding.models.progress", {
            done: formatBytes(state.downloaded),
            total: formatBytes(state.total),
            percent: Math.round(state.progress * 100),
          })
        : t("onboarding.models.starting")}
      {state.bytesPerSec !== null && ` · ${formatBytes(state.bytesPerSec)}/s`}
      {state.etaSeconds !== null &&
        ` · ${t("onboarding.models.eta", { count: Math.max(1, Math.ceil(state.etaSeconds / 60)) })}`}
    </p>
  );
};
