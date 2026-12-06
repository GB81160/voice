import React, { useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { getVersion } from "@tauri-apps/api/app";
import { FlaskConical, FolderOpen, Info, Monitor, RotateCcw, ShieldCheck, SlidersHorizontal, X } from "lucide-react";
import {
  commands,
  type ClipboardHandling,
  type LogLevel,
  type ModelUnloadTimeout,
  type PasteMethod,
  type ShortcutActivation,
} from "@/bindings";
import { VoiceLogo } from "@/components/brand/VoiceLogo";
import { useAppNav } from "@/components/layout/AppNav";
import { SETTINGS_TABS, type SettingsTab } from "@/components/layout/navigation";
import { Button, IconButton } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Card";
import { Dialog } from "@/components/ui/Dialog";
import { SettingRow, SettingsSection } from "@/components/ui/SettingRow";
import { TabPanel, Tabs } from "@/components/ui/Tabs";
import { ShortcutField } from "@/features/shortcut/ShortcutField";
import { useSettings } from "@/hooks/useSettings";
import { eraseData } from "@/lib/api/data";
import { ApiError } from "@/lib/api/invoke";
import { ERASE_CATEGORIES, type EraseCategory } from "@/lib/api/types";
import { ERASE_WORD, canErase, eraseArgs, toggleErase } from "./erase";
import { MicTest } from "./MicTest";
import { SelectRow, ToggleRow } from "./rows";

const icon16 = { size: 16, strokeWidth: 1.5, "aria-hidden": true } as const;
const TAB_ICONS: Record<SettingsTab, React.ReactNode> = {
  general: <SlidersHorizontal {...icon16} />,
  system: <Monitor {...icon16} />,
  experimental: <FlaskConical {...icon16} />,
  privacy: <ShieldCheck {...icon16} />,
  about: <Info {...icon16} />,
};

/* ---------- Général ---------- */

const GeneralTab: React.FC = () => {
  const { t } = useTranslation();
  const { getSetting, updateSetting, audioDevices, refreshAudioDevices } = useSettings();
  useEffect(() => {
    void refreshAudioDevices();
  }, [refreshAudioDevices]);
  const modes: ShortcutActivation[] = ["toggle", "push_to_talk", "hold_or_toggle"];
  return (
    <>
      <SettingsSection title={t("settings.general.shortcuts.title")} lead={t("settings.general.shortcuts.lead")}>
        <SettingRow title={t("settings.general.dictate.title")} description={t("settings.general.dictate.description")}>
          {() => <ShortcutField bindingId="transcribe" name={t("settings.general.dictate.title")} />}
        </SettingRow>
        <SettingRow title={t("settings.general.cancel.title")} description={t("settings.general.cancel.description")}>
          {() => <ShortcutField bindingId="cancel" name={t("settings.general.cancel.title")} />}
        </SettingRow>
        <SelectRow
          title={t("settings.general.mode.title")}
          description={t("settings.general.mode.description")}
          value={getSetting("shortcut_activation") ?? "toggle"}
          options={modes.map((m) => ({ value: m, label: t(`settings.general.mode.${m}`) }))}
          onChange={(v) => void updateSetting("shortcut_activation", v)}
        />
        <ToggleRow
          setting="command_mode_enabled"
          title={t("settings.general.command.title")}
          description={t("settings.general.command.description")}
        />
      </SettingsSection>
      <SettingsSection title={t("settings.general.microphone.title")} lead={t("settings.general.microphone.lead")}>
        <SelectRow
          title={t("settings.general.microphone.device")}
          description={t("settings.general.microphone.deviceDescription")}
          value={getSetting("selected_microphone") ?? "Default"}
          options={audioDevices.map((d) => ({
            value: d.name,
            label: d.name === "Default" ? t("settings.general.microphone.default") : d.name,
          }))}
          onChange={(v) => void updateSetting("selected_microphone", v)}
        />
        <MicTest />
      </SettingsSection>
    </>
  );
};

/* ---------- Système ---------- */

const SystemTab: React.FC = () => {
  const { t } = useTranslation();
  const nav = useAppNav();
  const { getSetting, updateSetting, refreshSettings, audioFeedbackEnabled } = useSettings();
  const volume = Math.round((getSetting("audio_feedback_volume") ?? 1) * 100);
  const methods: PasteMethod[] = ["ctrl_v", "ctrl_shift_v", "shift_insert", "direct"];
  const handlings: ClipboardHandling[] = ["dont_modify", "copy_to_clipboard"];
  const unloads: ModelUnloadTimeout[] = ["never", "min_2", "min_5", "min_10", "min_15", "hour_1"];
  const levels: LogLevel[] = ["error", "warn", "info", "debug", "trace"];
  const barShown = (getSetting("overlay_style") ?? "minimal") !== "none";
  const pasteDelay = getSetting("paste_delay_ms") ?? 60;

  return (
    <>
      <SettingsSection title={t("settings.system.startup.title")}>
        <ToggleRow
          setting="autostart_enabled"
          title={t("settings.system.startup.autostart.title")}
          description={t("settings.system.startup.autostart.description")}
        />
        <ToggleRow
          setting="start_hidden"
          title={t("settings.system.startup.hidden.title")}
          description={t("settings.system.startup.hidden.description")}
        />
        <ToggleRow
          setting="show_tray_icon"
          title={t("settings.system.startup.tray.title")}
          description={t("settings.system.startup.tray.description")}
          fallback
        />
      </SettingsSection>

      <SettingsSection title={t("settings.system.bar.title")} lead={t("settings.system.bar.lead")}>
        <SettingRow title={t("settings.system.bar.shown.title")} description={t("settings.system.bar.shown.description")}>
          {({ labelId, descriptionId }) => (
            <button
              type="button"
              role="switch"
              aria-checked={barShown}
              aria-labelledby={labelId}
              aria-describedby={descriptionId}
              className="ubd-switch"
              onClick={() => void updateSetting("overlay_style", barShown ? "none" : "minimal")}
            />
          )}
        </SettingRow>
        <SelectRow
          title={t("settings.system.bar.position.title")}
          description={t("settings.system.bar.position.description")}
          value={getSetting("overlay_position") ?? "bottom"}
          options={[
            { value: "bottom", label: t("settings.system.bar.position.bottom") },
            { value: "top", label: t("settings.system.bar.position.top") },
          ]}
          onChange={(v) => void updateSetting("overlay_position", v)}
        />
        <ToggleRow
          setting="overlay_always_visible"
          title={t("settings.system.bar.always.title")}
          description={t("settings.system.bar.always.description")}
        />
        <ToggleRow
          setting="bar_hidden_in_screen_share"
          title={t("settings.system.bar.hidden.title")}
          description={t("settings.system.bar.hidden.description")}
          fallback
        />
      </SettingsSection>

      <SettingsSection title={t("settings.system.sound.title")}>
        <ToggleRow
          setting="audio_feedback"
          title={t("settings.system.sound.feedback.title")}
          description={t("settings.system.sound.feedback.description")}
        />
        <SettingRow title={t("settings.system.sound.volume")} disabled={!audioFeedbackEnabled}>
          {({ labelId }) => (
            <div className="flex items-center gap-u3">
              <input
                type="range"
                min={0}
                max={100}
                step={5}
                value={volume}
                aria-labelledby={labelId}
                aria-valuetext={`${volume} %`}
                disabled={!audioFeedbackEnabled}
                onChange={(e) => void updateSetting("audio_feedback_volume", Number(e.target.value) / 100)}
                className="w-[160px] accent-[var(--ubd-accent-line)]"
              />
              <span className="w-[42px] text-end text-muted tabular-nums">{t("common.percent", { value: volume })}</span>
            </div>
          )}
        </SettingRow>
        <ToggleRow
          setting="mute_while_recording"
          title={t("settings.system.sound.mute.title")}
          description={t("settings.system.sound.mute.description")}
        />
      </SettingsSection>

      <SettingsSection title={t("settings.system.paste.title")} lead={t("settings.system.paste.lead")}>
        <SelectRow
          title={t("settings.system.paste.method.title")}
          description={t("settings.system.paste.method.description")}
          value={getSetting("paste_method") ?? "ctrl_v"}
          options={methods.map((m) => ({ value: m, label: t(`settings.system.paste.method.${m}`) }))}
          onChange={(v) => void updateSetting("paste_method", v)}
        />
        <SelectRow
          title={t("settings.system.paste.clipboard.title")}
          description={t("settings.system.paste.clipboard.description")}
          value={getSetting("clipboard_handling") ?? "dont_modify"}
          options={handlings.map((h) => ({ value: h, label: t(`settings.system.paste.clipboard.${h}`) }))}
          onChange={(v) => void updateSetting("clipboard_handling", v)}
        />
        <ToggleRow
          setting="append_trailing_space"
          title={t("settings.system.paste.space.title")}
          description={t("settings.system.paste.space.description")}
        />
      </SettingsSection>

      <SettingsSection title={t("settings.system.performance.title")}>
        <SelectRow
          title={t("settings.system.performance.unload.title")}
          description={t("settings.system.performance.unload.description")}
          value={getSetting("model_unload_timeout") ?? "min_10"}
          options={unloads.map((u) => ({ value: u, label: t(`settings.system.performance.unload.${u}`) }))}
          onChange={async (v) => {
            await commands.setModelUnloadTimeout(v);
            await refreshSettings();
          }}
        />
        <ToggleRow
          setting="vad_enabled"
          title={t("settings.system.performance.vad.title")}
          description={t("settings.system.performance.vad.description")}
          fallback
        />
      </SettingsSection>

      <SettingsSection title={t("settings.system.troubleshoot.title")} lead={t("settings.system.troubleshoot.lead")}>
        <SettingRow
          title={t("settings.system.troubleshoot.delay.title")}
          description={t("settings.system.troubleshoot.delay.description")}
        >
          {({ labelId, descriptionId }) => (
            <div className="flex items-center gap-u3">
              <input
                type="number"
                min={0}
                max={1000}
                step={10}
                value={pasteDelay}
                aria-labelledby={labelId}
                aria-describedby={descriptionId}
                onChange={(e) => void updateSetting("paste_delay_ms", Math.max(0, Math.min(1000, Number(e.target.value) || 0)))}
                className="ubd-field w-[96px] text-end"
              />
              <span className="text-muted">{t("settings.system.troubleshoot.delay.unit")}</span>
            </div>
          )}
        </SettingRow>
        <SelectRow
          title={t("settings.system.troubleshoot.log.title")}
          description={t("settings.system.troubleshoot.log.description")}
          value={getSetting("log_level") ?? "info"}
          options={levels.map((l) => ({ value: l, label: t(`settings.system.troubleshoot.log.${l}`) }))}
          onChange={(v) => void updateSetting("log_level", v)}
        />
        <SettingRow title={t("settings.system.troubleshoot.folders.title")} description={t("settings.system.troubleshoot.folders.description")}>
          {() => (
            <>
              <Button small icon={<FolderOpen {...icon16} />} onClick={() => void commands.openLogDir()}>
                {t("settings.system.troubleshoot.folders.logs")}
              </Button>
              <Button small icon={<FolderOpen {...icon16} />} onClick={() => void commands.openAppDataDir()}>
                {t("settings.system.troubleshoot.folders.data")}
              </Button>
            </>
          )}
        </SettingRow>
        <SettingRow title={t("settings.system.troubleshoot.replay.title")} description={t("settings.system.troubleshoot.replay.description")}>
          {() => (
            <Button small icon={<RotateCcw {...icon16} />} onClick={nav.replayOnboarding}>
              {t("settings.system.troubleshoot.replay.action")}
            </Button>
          )}
        </SettingRow>
      </SettingsSection>
    </>
  );
};

/* ---------- Expérimental ---------- */

const ExperimentalTab: React.FC = () => {
  const { t } = useTranslation();
  const { getSetting, updateSetting } = useSettings();
  type Submit = "off" | "enter" | "ctrl_enter";
  const submit: Submit = getSetting("auto_submit")
    ? getSetting("auto_submit_key") === "ctrl_enter"
      ? "ctrl_enter"
      : "enter"
    : "off";
  const submits: Submit[] = ["off", "enter", "ctrl_enter"];
  return (
    <SettingsSection title={t("settings.experimental.section")} lead={t("settings.experimental.lead")}>
      <SelectRow
        title={t("settings.experimental.submit.title")}
        description={t("settings.experimental.submit.description")}
        value={submit}
        options={submits.map((s) => ({ value: s, label: t(`settings.experimental.submit.${s}`) }))}
        onChange={async (v) => {
          if (v === "off") return updateSetting("auto_submit", false);
          await updateSetting("auto_submit_key", v);
          await updateSetting("auto_submit", true);
        }}
      />
      <ToggleRow
        setting="filler_word_removal_enabled"
        title={t("settings.experimental.fillers.title")}
        description={t("settings.experimental.fillers.description")}
      />
      <ToggleRow
        setting="press_enter_command"
        title={t("settings.experimental.pressEnter.title")}
        description={t("settings.experimental.pressEnter.description")}
      />
      <ToggleRow
        setting="learn_from_corrections"
        title={t("settings.experimental.learn.title")}
        description={t("settings.experimental.learn.description")}
        fallback
      />
    </SettingsSection>
  );
};

/* ---------- Données et confidentialité ---------- */

const PrivacyTab: React.FC = () => {
  const { t } = useTranslation();
  const [selected, setSelected] = useState<Set<EraseCategory>>(new Set());
  const [typed, setTyped] = useState("");
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<"done" | "failed" | "missing" | null>(null);
  const confirmId = useId();
  const all = selected.size === ERASE_CATEGORIES.length;

  const erase = async () => {
    setBusy(true);
    setResult(null);
    try {
      await eraseData(eraseArgs(selected));
      setResult("done");
      setSelected(new Set());
      setTyped("");
    } catch (e) {
      console.error("Failed to erase data:", e);
      setResult(e instanceof ApiError && e.missing ? "missing" : "failed");
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <section className="ubd-card flex items-start gap-u4 p-u7" aria-labelledby="privacy-local">
        <span className="flex h-[38px] w-[38px] shrink-0 items-center justify-center rounded-control bg-accent-soft text-ink">
          <ShieldCheck size={18} strokeWidth={1.5} aria-hidden="true" />
        </span>
        <div>
          <h3 id="privacy-local" className="ubd-card-title">
            {t("settings.privacy.local.title")}
          </h3>
          <ul className="mt-u2 flex list-disc flex-col gap-u1 ps-u5 text-muted">
            <li>{t("settings.privacy.local.audio")}</li>
            <li>{t("settings.privacy.local.history")}</li>
            <li>{t("settings.privacy.local.network")}</li>
          </ul>
        </div>
      </section>

      <SettingsSection title={t("settings.privacy.erase.title")} lead={t("settings.privacy.erase.lead")}>
        <div className="flex flex-col gap-u5 px-u7 py-u5">
          <fieldset className="flex flex-col gap-u3">
            <legend className="mb-u3 font-medium text-ink">{t("settings.privacy.erase.legend")}</legend>
            {[...ERASE_CATEGORIES, "all" as const].map((choice) => {
              const checked = choice === "all" ? all : selected.has(choice);
              return (
                <label key={choice} className="flex cursor-pointer items-center gap-u3">
                  <input
                    type="checkbox"
                    className="ubd-check"
                    checked={checked}
                    onChange={() => {
                      setSelected(toggleErase(selected, choice));
                      setResult(null);
                    }}
                  />
                  <span className={choice === "all" ? "font-semibold" : ""}>{t(`settings.privacy.erase.categories.${choice}`)}</span>
                </label>
              );
            })}
          </fieldset>
          <div className="flex flex-col gap-u2">
            <label htmlFor={confirmId} className="font-medium">
              {t("settings.privacy.erase.confirmLabel", { word: ERASE_WORD })}
            </label>
            <div className="flex flex-wrap items-center gap-u3">
              <input
                id={confirmId}
                value={typed}
                onChange={(e) => setTyped(e.target.value)}
                autoComplete="off"
                spellCheck={false}
                className="ubd-field w-[200px] uppercase"
              />
              <button
                type="button"
                className="ubd-button ubd-button--danger"
                disabled={busy || !canErase(selected, typed)}
                onClick={() => void erase()}
              >
                {t("settings.privacy.erase.action")}
              </button>
            </div>
          </div>
          {result && (
            <Notice tone={result === "done" ? "success" : "danger"}>
              {t(`settings.privacy.erase.result.${result}`)}
            </Notice>
          )}
        </div>
      </SettingsSection>
    </>
  );
};

/* ---------- À propos ---------- */

const AboutTab: React.FC = () => {
  const { t } = useTranslation();
  const [version, setVersion] = useState("");
  useEffect(() => {
    getVersion()
      .then(setVersion)
      .catch(() => setVersion(""));
  }, []);
  const licences = ["code", "font", "icons", "models"] as const;
  return (
    <>
      <section className="ubd-card flex flex-col gap-u3 p-u7">
        <VoiceLogo />
        <p className="ubd-card-title">{t("settings.about.version", { version: version || "—" })}</p>
        <p className="text-muted">{t("settings.about.local")}</p>
      </section>
      <SettingsSection title={t("settings.about.licences.title")}>
        <dl className="divide-y divide-line">
          {licences.map((key) => (
            <div key={key} className="flex flex-wrap justify-between gap-u3 px-u7 py-u3">
              <dt className="font-medium text-ink">{t(`settings.about.licences.${key}.name`)}</dt>
              <dd className="text-muted">{t(`settings.about.licences.${key}.licence`)}</dd>
            </div>
          ))}
        </dl>
      </SettingsSection>
    </>
  );
};

const TAB_CONTENT: Record<SettingsTab, React.FC> = {
  general: GeneralTab,
  system: SystemTab,
  experimental: ExperimentalTab,
  privacy: PrivacyTab,
  about: AboutTab,
};

/** Les réglages dans une fenêtre modale, un onglet par famille (§2). */
export const SettingsDialog: React.FC<{
  open: boolean;
  tab: SettingsTab;
  onTab: (tab: SettingsTab) => void;
  onClose: () => void;
}> = ({ open, tab, onTab, onClose }) => {
  const { t } = useTranslation();
  const { isLoading } = useSettings();
  const Content = TAB_CONTENT[tab];
  return (
    <Dialog open={open} onClose={onClose} title={t("settings.title")} width={920} bare>
      <div className="flex h-[min(680px,calc(100vh-48px))]">
        <div className="flex w-[230px] shrink-0 flex-col gap-u5 border-e border-line bg-paper-alt px-u4 py-u6">
          <p className="ubd-section-title px-u3" aria-hidden="true">
            {t("settings.title")}
          </p>
          <Tabs
            items={SETTINGS_TABS.map((id) => ({ id, label: t(`settings.tabs.${id}`), icon: TAB_ICONS[id] }))}
            value={tab}
            onChange={onTab}
            label={t("settings.tabsLabel")}
            variant="side"
            idPrefix="settings"
          />
        </div>
        <div className="relative min-w-0 flex-1 overflow-y-auto bg-canvas">
          <IconButton label={t("common.close")} onClick={onClose} className="sticky top-u4 z-10 float-end me-u4">
            <X size={18} strokeWidth={1.5} aria-hidden="true" />
          </IconButton>
          <TabPanel idPrefix="settings" id={tab} className="flex flex-col gap-u5 px-u7 pt-u6 pb-u7">
            <header>
              <h3 className="ubd-page-title">{t(`settings.tabs.${tab}`)}</h3>
              <p className="ubd-lead mt-u1">{t(`settings.leads.${tab}`)}</p>
            </header>
            {isLoading ? <p className="text-muted">{t("common.loading")}</p> : <Content />}
          </TabPanel>
        </div>
      </div>
    </Dialog>
  );
};
