import React, { useEffect, useReducer, useRef, useState } from "react";
import { Trans, useTranslation } from "react-i18next";
import { Check, Cpu, Hand, Keyboard, Mic, MicOff, MousePointerClick, ShieldCheck, Sparkles } from "lucide-react";
import { commands, events } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { Badge, Notice, ProgressBar } from "@/components/ui/Card";
import { Keys } from "@/components/ui/Keys";
import { Switch } from "@/components/ui/Switch";
import { useMicDenied } from "@/components/layout/MicAccessNotice";
import { DownloadProgressText } from "@/features/models/DownloadProgressText";
import { DEFAULT_MODEL, findVoiceModelInfo } from "@/features/models/voiceModels";
import { LevelMeter, useMicMeter } from "@/features/settings/MicTest";
import { ShortcutField } from "@/features/shortcut/ShortcutField";
import { shortcutKeys } from "@/features/shortcut/labels";
import { useSettings } from "@/hooks/useSettings";
import { dictationCancel } from "@/lib/api/dictation";
import { defaultLlm, downloadStateOf, llmDownloadStateOf } from "@/lib/models/downloadState";
import { formatBytes, formatModelSize } from "@/lib/utils/format";
import { useModelStore } from "@/stores/modelStore";
import { OnboardingShell } from "./OnboardingShell";
import { bindingPart, canContinue, heldParts, tryReducer, type TryState } from "./steps";

interface StepProps {
  onNext: () => void;
  onBack?: () => void;
}

/** Le raccourci de repli proposé quand Ctrl+Win est pris par une autre app. */
const FALLBACK_BINDING = "ctrl+shift+space";

const icon18 = { size: 18, strokeWidth: 1.5, "aria-hidden": true } as const;

const Continue: React.FC<{ onClick: () => void; disabled?: boolean; label?: string }> = ({
  onClick,
  disabled = false,
  label,
}) => {
  const { t } = useTranslation();
  return (
    <Button variant="primary" onClick={onClick} disabled={disabled}>
      {label ?? t("onboarding.continue")}
    </Button>
  );
};

/** Le raccourci de dictée, d'après les réglages. */
const useBinding = () => {
  const { getSetting } = useSettings();
  return getSetting("bindings")?.transcribe?.current_binding ?? "ctrl+super";
};

/* ---------- 1. Bienvenue ---------- */

export const WelcomeStep: React.FC<StepProps> = ({ onNext }) => {
  const { t } = useTranslation();
  const points = [
    { icon: Keyboard, key: "shortcut" },
    { icon: ShieldCheck, key: "local" },
    { icon: Cpu, key: "gpu" },
  ];
  return (
    <OnboardingShell
      step="welcome"
      title={t("onboarding.welcome.title")}
      lead={t("onboarding.welcome.lead")}
      primary={<Continue onClick={onNext} label={t("onboarding.welcome.start")} />}
    >
      <ul className="flex flex-col gap-u4">
        {points.map(({ icon: Icon, key }) => (
          <li key={key} className="flex items-start gap-u4">
            <span className="flex h-[34px] w-[34px] shrink-0 items-center justify-center rounded-control bg-accent-soft">
              <Icon {...icon18} />
            </span>
            <span className="pt-[7px]">{t(`onboarding.welcome.points.${key}`)}</span>
          </li>
        ))}
      </ul>
    </OnboardingShell>
  );
};

/* ---------- 2. Micro ---------- */

export const MicrophoneStep: React.FC<StepProps> = ({ onNext, onBack }) => {
  const { t } = useTranslation();
  const denied = useMicDenied();
  const { audioDevices, refreshAudioDevices, getSetting, updateSetting } = useSettings();
  const { level, heard, problem } = useMicMeter(!denied);
  useEffect(() => {
    void refreshAudioDevices();
  }, [refreshAudioDevices]);
  const selected = getSetting("selected_microphone") ?? "Default";
  return (
    <OnboardingShell
      step="microphone"
      title={t("onboarding.microphone.title")}
      lead={t("onboarding.microphone.lead")}
      onBack={onBack}
      primary={<Continue onClick={onNext} disabled={!canContinue("microphone", { micDenied: denied, modelStarted: false })} />}
    >
      {denied ? (
        <Notice tone="danger" icon={<MicOff {...icon18} />}>
          <p className="font-semibold">{t("micAccess.title")}</p>
          <p className="mt-[2px]">{t("micAccess.body")}</p>
          <Button small className="mt-u3" onClick={() => void commands.openMicrophonePrivacySettings()}>
            {t("micAccess.open")}
          </Button>
        </Notice>
      ) : (
        <>
          <fieldset className="flex flex-col gap-u2">
            <legend className="sr-only">{t("onboarding.microphone.legend")}</legend>
            {audioDevices.map((device) => {
              const checked = device.name === selected;
              return (
                <label
                  key={device.name}
                  className={`flex cursor-pointer items-center gap-u4 rounded-control border px-u4 py-u3 has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-offset-2 has-[:focus-visible]:outline-focus ${
                    checked ? "border-accent-line bg-accent-soft" : "border-line hover:bg-accent-soft"
                  }`}
                >
                  <input
                    type="radio"
                    name="microphone"
                    checked={checked}
                    onChange={() => void updateSetting("selected_microphone", device.name)}
                    className="sr-only"
                  />
                  <span
                    aria-hidden="true"
                    className={`flex h-[18px] w-[18px] items-center justify-center rounded-full border ${
                      checked ? "border-accent-line bg-accent" : "border-accent-line bg-paper"
                    }`}
                  >
                    {checked && <span className="h-[6px] w-[6px] rounded-full bg-ink" />}
                  </span>
                  <Mic {...icon18} className="text-muted" />
                  <span className="font-medium">
                    {device.name === "Default" ? t("settings.general.microphone.default") : device.name}
                  </span>
                </label>
              );
            })}
          </fieldset>
          <div className="ubd-card-alt flex flex-col gap-u3 px-u6 py-u5">
            <LevelMeter level={level} label={t("settings.general.micTest.meter")} />
            <p role="status" className={`flex items-center gap-u2 ${heard ? "font-semibold text-success-ink" : "text-muted"}`}>
              {heard && <Check size={16} strokeWidth={2} aria-hidden="true" />}
              {problem === "missing"
                ? t("onboarding.microphone.meterLater")
                : heard
                  ? t("onboarding.microphone.heard")
                  : t("onboarding.microphone.speak")}
            </p>
          </div>
        </>
      )}
    </OnboardingShell>
  );
};

/* ---------- 3. Modèles ---------- */

/**
 * Le modèle de nettoyage par défaut. Son téléchargement démarre une fois le modèle de
 * transcription sur le disque, pour que la dictée marche le plus tôt possible.
 */
const LlmDownloadCard: React.FC<{ asrReady: boolean }> = ({ asrReady }) => {
  const { t } = useTranslation();
  const store = useModelStore();
  const model = defaultLlm(store.llmModels);
  const state = model ? llmDownloadStateOf(store, model.id) : { state: "none" as const };
  const started = useRef(false);
  const [failed, setFailed] = useState(false);

  const start = async () => {
    if (!model) return;
    setFailed(false);
    if (!(await useModelStore.getState().downloadLlm(model.id))) setFailed(true);
  };

  useEffect(() => {
    if (!asrReady || !model || started.current) return;
    started.current = true;
    if (!model.downloaded && !model.downloading) void start();
  }, [asrReady, model]);

  if (store.llmLoaded && !model) return null;
  const name = model?.name ?? t("onboarding.models.llm");
  return (
    <div className="ubd-card-alt flex flex-col gap-u4 p-u6">
      <div className="flex items-start justify-between gap-u3">
        <div className="flex items-start gap-u3">
          <Sparkles {...icon18} className="mt-[2px] text-muted" />
          <div>
            <p className="ubd-card-title">{name}</p>
            <p className="text-muted">
              {t("onboarding.models.llmFacts", { size: model ? formatBytes(model.sizeBytes) : "" })}
            </p>
          </div>
        </div>
        {state.state === "ready" && (
          <Badge tone="success">
            <Check size={14} strokeWidth={1.5} aria-hidden="true" />
            {t("onboarding.models.ready")}
          </Badge>
        )}
      </div>
      {state.state === "downloading" && (
        <>
          <ProgressBar value={state.progress} label={t("onboarding.models.progressLabel", { name })} />
          <DownloadProgressText state={state} />
        </>
      )}
      {state.state === "checking" && <p className="text-muted">{t("onboarding.models.checking")}</p>}
      {state.state === "none" && !failed && (
        <p className="text-muted">{asrReady ? t("onboarding.models.starting") : t("onboarding.models.llmNext")}</p>
      )}
      {failed && (
        <div className="flex flex-wrap items-center gap-u3">
          <Notice tone="danger">{t("onboarding.models.failed")}</Notice>
          <Button small onClick={() => void start()}>
            {t("onboarding.models.retry")}
          </Button>
        </div>
      )}
    </div>
  );
};

export const ModelsStep: React.FC<StepProps> = ({ onNext, onBack }) => {
  const { t } = useTranslation();
  const models = useModelStore((s) => s.models);
  const downloadingModels = useModelStore((s) => s.downloadingModels);
  const verifyingModels = useModelStore((s) => s.verifyingModels);
  const downloadProgress = useModelStore((s) => s.downloadProgress);
  const info = findVoiceModelInfo(DEFAULT_MODEL, models);
  const modelId = info?.id ?? "";
  const state = downloadStateOf({ models, downloadingModels, verifyingModels, downloadProgress }, modelId);
  const loaded = useModelStore((s) => s.initialized);
  const current = useModelStore((s) => s.currentModel);
  const [failed, setFailed] = useState(false);
  const started = useRef(false);

  const start = async () => {
    setFailed(false);
    const ok = !!modelId && (await useModelStore.getState().downloadModel(modelId));
    if (!ok) setFailed(true);
  };

  // Le téléchargement démarre tout seul dès que le catalogue est connu.
  useEffect(() => {
    if (!loaded || !info || started.current) return;
    started.current = true;
    if (!info.is_downloaded && !info.is_downloading) void start();
  }, [loaded, info]);

  // Une fois sur le disque, il devient le modèle utilisé.
  const ready = state.state === "ready";
  useEffect(() => {
    if (ready && modelId && current !== modelId) void useModelStore.getState().selectModel(modelId);
  }, [ready, current, modelId]);

  const name = info?.name ?? DEFAULT_MODEL.catalogId;
  const size = formatModelSize(info?.size_mb);
  const underWay = state.state === "downloading" || state.state === "checking";
  const llm = useModelStore((s) => {
    const model = defaultLlm(s.llmModels);
    return model ? llmDownloadStateOf(s, model.id).state : "none";
  });
  const anyUnderWay = underWay || llm === "downloading" || llm === "checking";

  return (
    <OnboardingShell
      step="models"
      title={t("onboarding.models.title")}
      lead={t("onboarding.models.lead")}
      onBack={onBack}
      secondary={failed ? <Button onClick={() => void start()}>{t("onboarding.models.retry")}</Button> : undefined}
      primary={<Continue onClick={onNext} disabled={!canContinue("models", { micDenied: false, modelStarted: ready || underWay })} />}
    >
      <div className="ubd-card-alt flex flex-col gap-u4 p-u6">
        <div className="flex items-start justify-between gap-u3">
          <div className="flex items-start gap-u3">
            <Mic {...icon18} className="mt-[2px] text-muted" />
            <div>
              <p className="ubd-card-title">{name}</p>
              <p className="text-muted">{t("onboarding.models.asrFacts", { size: size ?? "" })}</p>
            </div>
          </div>
          {ready && (
            <Badge tone="success">
              <Check size={14} strokeWidth={1.5} aria-hidden="true" />
              {t("onboarding.models.ready")}
            </Badge>
          )}
        </div>
        {state.state === "downloading" && (
          <>
            <ProgressBar value={state.progress} label={t("onboarding.models.progressLabel", { name })} />
            <DownloadProgressText state={state} />
          </>
        )}
        {state.state === "checking" && <p className="text-muted">{t("onboarding.models.checking")}</p>}
        {!loaded && <p className="text-muted">{t("common.loading")}</p>}
        {loaded && !info && <Notice tone="danger">{t("onboarding.models.missing")}</Notice>}
        {failed && <Notice tone="danger">{t("onboarding.models.failed")}</Notice>}
      </div>
      <LlmDownloadCard asrReady={ready} />
      <p className="text-muted">{anyUnderWay ? t("onboarding.models.keepGoing") : t("onboarding.models.note")}</p>
    </OnboardingShell>
  );
};

/* ---------- 4. Raccourci ---------- */

export const ShortcutStep: React.FC<StepProps> = ({ onNext, onBack }) => {
  const { t } = useTranslation();
  const binding = useBinding();
  const { updateBinding } = useSettings();
  const [pressed, setPressed] = useState<Set<string>>(new Set());
  const [worked, setWorked] = useState(false);
  const lit = heldParts(binding, pressed);
  const allLit = lit.length > 0 && lit.every(Boolean);

  useEffect(() => {
    void Promise.all([commands.initializeEnigo(), commands.initializeShortcuts()]).catch((e: unknown) =>
      console.warn("Failed to initialize shortcuts:", e),
    );
  }, []);

  // Les touches s'allument quand elles sont tenues.
  useEffect(() => {
    const down = (e: KeyboardEvent) => setPressed((p) => new Set(p).add(bindingPart(e.key)));
    const up = (e: KeyboardEvent) =>
      setPressed((p) => {
        const next = new Set(p);
        next.delete(bindingPart(e.key));
        return next;
      });
    const reset = () => setPressed(new Set());
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    window.addEventListener("blur", reset);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
      window.removeEventListener("blur", reset);
    };
  }, []);

  // Le back a entendu le raccourci : succès, et l'enregistrement de test est abandonné.
  useEffect(() => {
    const off = events.recordingStateEvent.listen(({ payload }) => {
      if (payload.phase === "started") {
        setWorked(true);
        void dictationCancel().catch(() => undefined);
      }
    });
    return () => void off.then((unlisten) => unlisten());
  }, []);

  useEffect(() => {
    if (allLit) setWorked(true);
  }, [allLit]);

  return (
    <OnboardingShell
      step="shortcut"
      title={t("onboarding.shortcut.title")}
      lead={t("onboarding.shortcut.lead")}
      onBack={onBack}
      primary={<Continue onClick={onNext} />}
    >
      <div className="grid grid-cols-2 gap-u4">
        {(["tap", "hold"] as const).map((kind) => (
          <div key={kind} className="ubd-card-alt flex flex-col gap-u2 px-u5 py-u4">
            <span className="flex items-center gap-u2 font-semibold">
              {kind === "tap" ? <MousePointerClick {...icon18} /> : <Hand {...icon18} />}
              {t(`onboarding.shortcut.${kind}.title`)}
            </span>
            <span className="text-muted">{t(`onboarding.shortcut.${kind}.body`)}</span>
          </div>
        ))}
      </div>
      <div className="flex flex-col items-center gap-u4 rounded-card border border-line bg-paper-alt px-u6 py-u6">
        <div className="flex items-center gap-u3" role="img" aria-label={t("onboarding.shortcut.keysLabel")}>
          {shortcutKeys(binding).map((label, i) => (
            <kbd
              key={`${label}-${i}`}
              className={`flex h-[54px] min-w-[72px] items-center justify-center rounded-control border px-u5 text-[17px] font-semibold transition-colors ${
                lit[i] || worked
                  ? "border-accent-line bg-accent text-ink shadow-[0_3px_0_var(--ubd-accent-line)]"
                  : "border-accent-line bg-paper text-ink shadow-[0_3px_0_var(--ubd-line-strong)]"
              }`}
            >
              {label}
            </kbd>
          ))}
        </div>
        <p role="status" className={worked ? "flex items-center gap-u2 font-semibold text-success-ink" : "text-muted"}>
          {worked && <Check size={16} strokeWidth={2} aria-hidden="true" />}
          {worked ? t("onboarding.shortcut.worked") : t("onboarding.shortcut.press")}
        </p>
      </div>
      {!worked && (
        <details className="rounded-card border border-line bg-paper px-u5 py-u4">
          <summary className="cursor-pointer font-semibold">{t("onboarding.shortcut.conflict.title")}</summary>
          <div className="mt-u3 flex flex-col gap-u3">
            <p className="text-muted">{t("onboarding.shortcut.conflict.body")}</p>
            <div className="flex flex-wrap items-center gap-u3">
              <Button small onClick={() => void updateBinding("transcribe", FALLBACK_BINDING)}>
                <Trans i18nKey="onboarding.shortcut.conflict.fallback" components={{ keys: <Keys binding={FALLBACK_BINDING} /> }} />
              </Button>
              <ShortcutField bindingId="transcribe" name={t("settings.general.dictate.title")} />
            </div>
          </div>
        </details>
      )}
    </OnboardingShell>
  );
};

/* ---------- 5. Essai dans un faux e-mail ---------- */

export const TryStep: React.FC<StepProps> = ({ onNext, onBack }) => {
  const { t } = useTranslation();
  const binding = useBinding();
  const field = useRef<HTMLTextAreaElement>(null);
  const [state, dispatch] = useReducer(tryReducer, { kind: "waiting" } as TryState);
  const [succeeded, setSucceeded] = useState(false);

  // Les raccourcis et le collage ne sont mis en place qu'après le premier lancement ; l'essai en a besoin dès maintenant.
  useEffect(() => {
    void Promise.all([commands.initializeEnigo(), commands.initializeShortcuts()]).catch((e: unknown) =>
      console.warn("Failed to initialize shortcuts for the try:", e),
    );
    field.current?.focus();
  }, []);

  useEffect(() => {
    const offState = events.recordingStateEvent.listen(({ payload }) => {
      if (payload.phase === "started") dispatch({ type: "started" });
      else if (payload.phase === "stopped") dispatch({ type: "stopped" });
      else if (payload.phase === "cancelled") dispatch({ type: "cancelled" });
    });
    const offDone = events.transcriptionCompleteEvent.listen(({ payload }) => {
      // Le collage arrive juste après cet événement : lire le champ un instant plus tard.
      setTimeout(() => {
        const fieldHasText = !!field.current?.value.trim();
        dispatch({ type: "completed", outcome: payload.outcome, fieldHasText });
        if (payload.outcome === "typed" && fieldHasText) setSucceeded(true);
      }, 400);
    });
    return () => {
      void offState.then((off) => off());
      void offDone.then((off) => off());
    };
  }, []);

  const tone =
    state.kind === "success"
      ? "success"
      : ["silent", "noWords", "failed", "nothingTyped"].includes(state.kind)
        ? "warning"
        : "info";

  return (
    <OnboardingShell
      step="try"
      title={t("onboarding.try.title")}
      lead={<Trans i18nKey="onboarding.try.lead" components={{ keys: <Keys binding={binding} /> }} />}
      onBack={onBack}
      secondary={
        succeeded ? undefined : (
          <Button variant="quiet" onClick={onNext}>
            {t("onboarding.try.skip")}
          </Button>
        )
      }
      primary={<Continue onClick={onNext} disabled={!succeeded} />}
    >
      <div className="overflow-hidden rounded-card border border-line bg-paper" aria-label={t("onboarding.try.window")} role="group">
        <div className="flex items-center justify-between border-b border-line bg-paper-alt px-u5 py-u2">
          <span className="text-[12px] font-semibold text-muted">{t("onboarding.try.windowTitle")}</span>
          <span className="flex gap-[6px]" aria-hidden="true">
            <span className="h-[8px] w-[8px] rounded-full bg-line-strong" />
            <span className="h-[8px] w-[8px] rounded-full bg-line-strong" />
            <span className="h-[8px] w-[8px] rounded-full bg-line-strong" />
          </span>
        </div>
        <dl className="divide-y divide-line border-b border-line">
          <div className="flex gap-u3 px-u5 py-u2">
            <dt className="w-[56px] text-muted">{t("onboarding.try.to")}</dt>
            <dd className="font-medium">{t("onboarding.try.recipient")}</dd>
          </div>
          <div className="flex gap-u3 px-u5 py-u2">
            <dt className="w-[56px] text-muted">{t("onboarding.try.subject")}</dt>
            <dd className="font-medium">{t("onboarding.try.subjectValue")}</dd>
          </div>
        </dl>
        <label htmlFor="try-body" className="sr-only">
          {t("onboarding.try.fieldLabel")}
        </label>
        <textarea
          id="try-body"
          ref={field}
          rows={5}
          placeholder={t("onboarding.try.placeholder")}
          className="block w-full resize-none bg-paper px-u5 py-u4 text-[14px] leading-[1.6] text-ink placeholder:text-muted focus-visible:outline-2 focus-visible:outline-offset-[-3px] focus-visible:outline-focus"
        />
      </div>
      <Notice tone={tone}>
        <span aria-live="polite">{t(`onboarding.try.state.${state.kind}`)}</span>
      </Notice>
    </OnboardingShell>
  );
};

/* ---------- 6. Prêt ---------- */

export const DoneStep: React.FC<{ onFinish: (atLogin: boolean) => void; onBack: () => void }> = ({ onFinish, onBack }) => {
  const { t } = useTranslation();
  const binding = useBinding();
  const [atLogin, setAtLogin] = useState(true);
  const [busy, setBusy] = useState(false);
  return (
    <OnboardingShell
      step="done"
      title={t("onboarding.done.title")}
      lead={t("onboarding.done.lead")}
      onBack={onBack}
      primary={
        <Button
          variant="primary"
          disabled={busy}
          onClick={() => {
            setBusy(true);
            onFinish(atLogin);
          }}
        >
          {t("onboarding.done.finish")}
        </Button>
      }
    >
      <div className="flex flex-col items-center gap-u3 rounded-card border border-accent-line bg-accent-soft px-u6 py-u6 text-center">
        <Keys binding={binding} className="scale-125" />
        <p className="mt-u2 font-medium">{t("onboarding.done.reminder")}</p>
      </div>
      <div className="ubd-card-alt flex items-center justify-between gap-u4 px-u6 py-u4">
        <div>
          <p id="done-login" className="font-medium">
            {t("onboarding.done.atLogin.title")}
          </p>
          <p id="done-login-desc" className="text-muted">
            {t("onboarding.done.atLogin.description")}
          </p>
        </div>
        <Switch checked={atLogin} onChange={setAtLogin} labelledBy="done-login" describedBy="done-login-desc" />
      </div>
      <p className="text-muted">{t("onboarding.done.tray")}</p>
    </OnboardingShell>
  );
};
