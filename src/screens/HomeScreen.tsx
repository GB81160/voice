import React, { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowRight, Clock, Cpu, Flame, Gauge, Mic, Type } from "lucide-react";
import { PageHeader } from "@/components/layout/PageHeader";
import { useAppNav } from "@/components/layout/AppNav";
import { Button } from "@/components/ui/Button";
import { Card, Notice } from "@/components/ui/Card";
import { EmptyState } from "@/components/ui/EmptyState";
import { DictationList } from "@/features/history/DictationList";
import { useHistoryList } from "@/features/history/useHistoryList";
import { useStats } from "@/features/history/useStats";
import { formatCount, formatMinutes, greetingKey } from "@/features/home/format";
import { ShortcutSentence } from "@/features/shortcut/ShortcutSentence";
import { useModelStore } from "@/stores/modelStore";

/** Le nombre de dictées récentes que liste l'écran d'accueil. */
const RECENT_COUNT = 8;

const iconProps = { size: 18, strokeWidth: 1.5, "aria-hidden": true } as const;

const Stat: React.FC<{ icon: React.ReactNode; value: string; unit?: string; label: string }> = ({
  icon,
  value,
  unit,
  label,
}) => (
  <Card as="li" className="flex flex-col gap-u3 px-u6 py-u5">
    <span className="flex h-[34px] w-[34px] items-center justify-center rounded-control bg-accent-soft text-ink">
      {icon}
    </span>
    <p className="flex items-baseline gap-[5px]">
      <span className="text-[26px] leading-none font-semibold tracking-[-0.5px] text-ink tabular-nums">{value}</span>
      {unit && <span className="font-medium text-muted">{unit}</span>}
    </p>
    <p className="text-muted">{label}</p>
  </Card>
);

/** Une dictée lancée à la main, pour voir le raccourci marcher sans quitter Voice. */
const TryZone: React.FC = () => {
  const { t } = useTranslation();
  const id = useId();
  return (
    <Card className="flex flex-col gap-u3 p-u7">
      <label htmlFor={id} className="ubd-card-title">
        {t("home.try.title")}
      </label>
      <ShortcutSentence className="text-muted" />
      <textarea id={id} rows={4} autoFocus placeholder={t("home.try.placeholder")} className="ubd-field" />
    </Card>
  );
};

export const HomeScreen: React.FC = () => {
  const { t } = useTranslation();
  const nav = useAppNav();
  const { stats } = useStats();
  const history = useHistoryList("", RECENT_COUNT);
  const [trying, setTrying] = useState(false);
  const modelsLoaded = useModelStore((s) => s.initialized);
  const hasModel = useModelStore((s) => s.models.some((m) => m.is_downloaded));
  const greeting = t(`home.greeting.${greetingKey(new Date().getHours())}`);
  const saved = formatMinutes(stats?.minutesSaved ?? 0);
  const recent = history.items.slice(0, RECENT_COUNT);

  return (
    <div className="flex flex-col gap-u7">
      <PageHeader title={greeting} lead={<ShortcutSentence />} />

      {modelsLoaded && !hasModel && (
        <Notice tone="warning" icon={<Cpu {...iconProps} />}>
          <p className="font-semibold">{t("home.setup.title")}</p>
          <p className="mt-[2px]">{t("home.setup.body")}</p>
          <Button small className="mt-u3" onClick={() => nav.go("models")}>
            {t("home.setup.action")}
          </Button>
        </Notice>
      )}

      <section aria-labelledby="home-stats">
        <h2 id="home-stats" className="sr-only">
          {t("home.stats.title")}
        </h2>
        <ul className="grid grid-cols-2 gap-u5 lg:grid-cols-4">
          <Stat
            icon={<Flame {...iconProps} />}
            value={formatCount(stats?.dayStreak ?? 0)}
            label={t("home.stats.streak", { count: stats?.dayStreak ?? 0 })}
          />
          <Stat
            icon={<Type {...iconProps} />}
            value={formatCount(stats?.totalWords ?? 0)}
            label={t("home.stats.words", { count: stats?.totalWords ?? 0 })}
          />
          <Stat
            icon={<Gauge {...iconProps} />}
            value={stats && stats.wordsPerMinute > 0 ? formatCount(stats.wordsPerMinute) : t("home.stats.none")}
            label={t("home.stats.speed")}
          />
          <Stat
            icon={<Clock {...iconProps} />}
            value={saved.value}
            unit={saved.unit ? t(`home.stats.units.${saved.unit}`) : undefined}
            label={t("home.stats.saved")}
          />
        </ul>
      </section>

      <section aria-labelledby="home-recent" className="flex flex-col gap-u4">
        <div className="flex items-center justify-between">
          <h2 id="home-recent" className="ubd-section-title">
            {t("home.recent.title")}
          </h2>
          {recent.length > 0 && (
            <Button variant="quiet" small onClick={() => nav.go("history")} icon={<ArrowRight size={16} strokeWidth={1.5} aria-hidden="true" />}>
              {t("home.recent.all")}
            </Button>
          )}
        </div>
        {history.loading ? (
          <p className="text-muted">{t("common.loading")}</p>
        ) : history.error ? (
          <Notice tone="danger">{t("history.loadFailed")}</Notice>
        ) : recent.length === 0 ? (
          trying ? (
            <TryZone />
          ) : (
            <EmptyState
              icon={<Mic size={22} strokeWidth={1.5} aria-hidden="true" />}
              title={t("home.empty.title")}
              actions={
                <Button variant="primary" onClick={() => setTrying(true)}>
                  {t("home.empty.action")}
                </Button>
              }
            >
              {t("home.empty.body")}
            </EmptyState>
          )
        ) : (
          <DictationList items={recent} onDelete={history.remove} />
        )}
      </section>
    </div>
  );
};
