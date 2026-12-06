import React, { useCallback, useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { AppWindow, Check, CodeXml, Eraser, FileText, Mail, MessageCircle, Plus, X } from "lucide-react";
import { PageHeader } from "@/components/layout/PageHeader";
import { Button, IconButton } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Card";
import { TabPanel, Tabs, type TabItem } from "@/components/ui/Tabs";
import { CLEANUP_RESULTS, CLEANUP_SPOKEN, TONE_EXAMPLES, parseMarked } from "@/features/style/examples";
import { ApiError, errorDetail } from "@/lib/api/invoke";
import { styleGet, styleSetCleanupLevel, styleSetFamilyApps, styleSetFamilyTone } from "@/lib/api/style";
import {
  CLEANUP_LEVELS,
  STYLE_FAMILIES,
  TONES,
  type CleanupLevel,
  type StyleFamily,
  type StyleFamilyId,
  type StyleState,
  type Tone,
} from "@/lib/api/types";
import { notify } from "@/stores/noticeStore";

type StyleTab = StyleFamilyId | "cleanup";

const icon16 = { size: 16, strokeWidth: 1.5, "aria-hidden": true } as const;
const TAB_ICONS: Record<StyleTab, React.ReactNode> = {
  email: <Mail {...icon16} />,
  chat: <MessageCircle {...icon16} />,
  documents: <FileText {...icon16} />,
  code: <CodeXml {...icon16} />,
  other: <AppWindow {...icon16} />,
  cleanup: <Eraser {...icon16} />,
};

/** Ce qu'affiche l'écran tant que style_get n'a pas répondu (ou s'il ne peut pas). */
const DEFAULT_STYLE: StyleState = {
  families: [
    { family: "email", tone: "formal", apps: ["outlook.exe", "thunderbird.exe"] },
    { family: "chat", tone: "casual", apps: ["slack.exe", "ms-teams.exe", "discord.exe", "whatsapp.exe"] },
    { family: "documents", tone: "formal", apps: ["winword.exe", "notion.exe", "obsidian.exe"] },
    { family: "code", tone: "neutral", apps: ["code.exe", "cursor.exe", "windowsterminal.exe"] },
    { family: "other", tone: "neutral", apps: [] },
  ],
  cleanupLevel: "medium",
};

/** Un exemple avec les ajouts du ton surlignés. */
const Marked: React.FC<{ source: string }> = ({ source }) => (
  <>
    {parseMarked(source).map((part, i) =>
      part.marked ? (
        <mark key={i} className="ubd-mark">
          {part.text}
        </mark>
      ) : (
        <React.Fragment key={i}>{part.text}</React.Fragment>
      ),
    )}
  </>
);

/** Une carte dans un groupe radio : le radio natif garde les flèches et Espace fonctionnels. */
function ChoiceCard<T extends string>({
  name,
  value,
  checked,
  onChange,
  title,
  description,
  example,
  exampleLabel,
}: {
  name: string;
  value: T;
  checked: boolean;
  onChange: (value: T) => void;
  title: string;
  description: string;
  example: string;
  exampleLabel: string;
}) {
  const { t } = useTranslation();
  const id = useId();
  return (
    <label
      htmlFor={id}
      className={`flex cursor-pointer flex-col gap-u4 rounded-card border p-u6 transition-colors has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-offset-2 has-[:focus-visible]:outline-focus ${
        checked ? "border-accent-line bg-paper shadow-[inset_0_0_0_1px_var(--ubd-accent-line)]" : "border-line bg-paper hover:border-line-strong"
      }`}
    >
      <input
        id={id}
        type="radio"
        name={name}
        value={value}
        checked={checked}
        onChange={() => onChange(value)}
        className="sr-only"
        aria-describedby={`${id}-desc`}
      />
      <span className="flex items-start justify-between gap-u3">
        <span className="ubd-card-title">{title}</span>
        <span
          aria-hidden="true"
          className={`flex h-[22px] w-[22px] shrink-0 items-center justify-center rounded-full border ${
            checked ? "border-accent-line bg-accent text-ink" : "border-line-strong bg-paper"
          }`}
        >
          {checked && <Check size={14} strokeWidth={2} />}
        </span>
      </span>
      <span id={`${id}-desc`} className="text-muted">
        {description}
      </span>
      <span className="flex flex-1 flex-col gap-u2 rounded-control border border-line bg-paper-alt px-u4 py-u3">
        <span className="ubd-eyebrow">{exampleLabel}</span>
        <span className="text-[13px] leading-[1.6] text-ink">
          <Marked source={example} />
        </span>
      </span>
      {checked && <span className="sr-only">{t("style.chosen")}</span>}
    </label>
  );
}

/** Les exécutables auxquels s'applique une famille, en puces amovibles plus un champ d'ajout. */
const AppsEditor: React.FC<{ family: StyleFamily; onChange: (apps: string[]) => void }> = ({ family, onChange }) => {
  const { t } = useTranslation();
  const [draft, setDraft] = useState("");
  const inputId = useId();
  const add = () => {
    const exe = draft.trim().toLowerCase();
    if (!exe) return;
    const name = exe.endsWith(".exe") ? exe : `${exe}.exe`;
    if (!family.apps.includes(name)) onChange([...family.apps, name]);
    setDraft("");
  };
  return (
    <div className="flex flex-col gap-u3">
      {family.apps.length === 0 ? (
        <p className="text-muted">{t("style.apps.none")}</p>
      ) : (
        <ul className="flex flex-wrap gap-u2" aria-label={t("style.apps.listLabel")}>
          {family.apps.map((app) => (
            <li key={app} className="ubd-chip min-h-[30px] pe-[2px] text-[12px] font-medium">
              {app}
              <IconButton
                label={t("style.apps.remove", { app })}
                onClick={() => onChange(family.apps.filter((a) => a !== app))}
                className="h-[24px] w-[24px]"
              >
                <X size={13} strokeWidth={1.5} aria-hidden="true" />
              </IconButton>
            </li>
          ))}
        </ul>
      )}
      <form
        className="flex flex-wrap items-center gap-u2"
        onSubmit={(e) => {
          e.preventDefault();
          add();
        }}
      >
        <label htmlFor={inputId} className="sr-only">
          {t("style.apps.inputLabel")}
        </label>
        <input
          id={inputId}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          placeholder={t("style.apps.placeholder")}
          className="ubd-field w-[240px]"
        />
        <Button small type="submit" icon={<Plus {...icon16} />} disabled={!draft.trim()}>
          {t("style.apps.add")}
        </Button>
      </form>
    </div>
  );
};

export const StyleScreen: React.FC = () => {
  const { t } = useTranslation();
  const [tab, setTab] = useState<StyleTab>("email");
  const [style, setStyle] = useState<StyleState>(DEFAULT_STYLE);
  const [problem, setProblem] = useState<"missing" | "failed" | null>(null);

  const load = useCallback(() => {
    styleGet()
      .then((next) => {
        setStyle(next);
        setProblem(null);
      })
      .catch((e: unknown) => {
        console.error("Failed to load the style:", e);
        setProblem(e instanceof ApiError && e.missing ? "missing" : "failed");
      });
  }, []);
  useEffect(load, [load]);

  /** Applique un changement tout de suite, et revient en arrière si le back le refuse. */
  const apply = async (next: StyleState, save: () => Promise<unknown>) => {
    const previous = style;
    setStyle(next);
    try {
      await save();
    } catch (e) {
      console.error("Failed to save the style:", e);
      setStyle(previous);
      notify({ title: t("style.errors.save"), detail: errorDetail(e) });
    }
  };

  const family = (id: StyleFamilyId): StyleFamily =>
    style.families.find((f) => f.family === id) ?? { family: id, tone: "neutral", apps: [] };
  const withFamily = (next: StyleFamily): StyleState => ({
    ...style,
    families: STYLE_FAMILIES.map((id) => (id === next.family ? next : family(id))),
  });

  const tabs: TabItem<StyleTab>[] = [...STYLE_FAMILIES, "cleanup" as const].map((id) => ({
    id,
    label: t(`style.tabs.${id}`),
    icon: TAB_ICONS[id],
  }));

  return (
    <div className="flex flex-col gap-u6">
      <PageHeader title={t("style.title")} lead={t("style.lead")} />

      {problem && (
        <Notice tone={problem === "missing" ? "warning" : "danger"}>
          <p className="font-semibold">{problem === "missing" ? t("common.unavailableTitle") : t("style.errors.load")}</p>
          <p className="mt-[2px]">{problem === "missing" ? t("style.errors.preview") : t("common.retryHint")}</p>
        </Notice>
      )}

      <Tabs items={tabs} value={tab} onChange={setTab} label={t("style.tabsLabel")} idPrefix="style" />

      {tab === "cleanup" ? (
        <TabPanel idPrefix="style" id="cleanup" className="flex flex-col gap-u5">
          <div className="ubd-card-alt flex flex-col gap-u2 px-u6 py-u5">
            <p className="ubd-eyebrow">{t("style.cleanup.spoken")}</p>
            <p className="text-[14px] leading-[1.6] text-ink">{t("style.cleanup.quoted", { text: CLEANUP_SPOKEN })}</p>
          </div>
          <fieldset className="grid grid-cols-1 gap-u5 lg:grid-cols-3">
            <legend className="sr-only">{t("style.cleanup.legend")}</legend>
            {CLEANUP_LEVELS.map((level) => (
              <ChoiceCard<CleanupLevel>
                key={level}
                name="cleanup"
                value={level}
                checked={style.cleanupLevel === level}
                onChange={(cleanupLevel) => void apply({ ...style, cleanupLevel }, () => styleSetCleanupLevel(cleanupLevel))}
                title={t(`style.cleanup.levels.${level}.title`)}
                description={t(`style.cleanup.levels.${level}.description`)}
                example={CLEANUP_RESULTS[level]}
                exampleLabel={t("style.cleanup.result")}
              />
            ))}
          </fieldset>
          <p className="text-muted">{t("style.cleanup.rawKept")}</p>
        </TabPanel>
      ) : (
        <TabPanel idPrefix="style" id={tab} className="flex flex-col gap-u5">
          <section className="ubd-card-alt flex flex-col gap-u4 px-u6 py-u5" aria-labelledby="style-apps">
            <div>
              <h2 id="style-apps" className="font-semibold text-ink">
                {t(`style.families.${tab}.applies`)}
              </h2>
              <p className="mt-[2px] text-muted">{t("style.apps.lead")}</p>
            </div>
            <AppsEditor
              family={family(tab)}
              onChange={(apps) => void apply(withFamily({ ...family(tab), apps }), () => styleSetFamilyApps(tab, apps))}
            />
          </section>
          <fieldset className="grid grid-cols-1 gap-u5 lg:grid-cols-3">
            <legend className="sr-only">{t("style.toneLegend", { family: t(`style.tabs.${tab}`) })}</legend>
            {TONES.map((tone) => (
              <ChoiceCard<Tone>
                key={tone}
                name={`tone-${tab}`}
                value={tone}
                checked={family(tab).tone === tone}
                onChange={(next) => void apply(withFamily({ ...family(tab), tone: next }), () => styleSetFamilyTone(tab, next))}
                title={t(`style.tones.${tone}.title`)}
                description={t(`style.tones.${tone}.description`)}
                example={TONE_EXAMPLES[tab][tone]}
                exampleLabel={t(`style.families.${tab}.example`)}
              />
            ))}
          </fieldset>
          <p className="text-muted">{t("style.toneNote")}</p>
        </TabPanel>
      )}
    </div>
  );
};
