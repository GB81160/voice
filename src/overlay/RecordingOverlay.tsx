import { listen } from "@tauri-apps/api/event";
import React, { useEffect, useLayoutEffect, useReducer, useRef, useState } from "react";
import type { DictionarySuggestion, HitArea } from "@/bindings";
import { useTranslation } from "react-i18next";
import { Check, TriangleAlert, WandSparkles, X } from "lucide-react";
import "./RecordingOverlay.css";
import { commands, events, type Notice } from "@/bindings";
import { shortcutText } from "@/features/shortcut/labels";
import { dictationCancel, dictationStart, dictationStop } from "@/lib/api/dictation";
import { EVENTS, parseOverlayState } from "@/lib/api/events";
import { noticeDisplay } from "@/lib/notices";
import { barReducer, elapsedSeconds, formatTimer, initialBarState, smoothLevels } from "./barState";
import { hitAreasOf, sameAreas } from "./hitAreas";

/** Le titre français d'un avis ; un code inconnu se rabat sur l'erreur générique. */
const noticeTitleKey = (notice: Notice): string => noticeDisplay(notice.code)?.title ?? "overlay.error";

/** Les barres de l'onde ; les niveaux du micro arrivent en 16 tranches. */
const BARS = 15;
const LEVELS = 16;

/**
 * La barre flottante de Voice. Les états viennent de `overlay-state` (contrat §6) et des
 * événements que le back envoie déjà ; la logique vit dans barState.ts. La
 * fenêtre ne prend jamais le focus (le back la crée non focalisable).
 */
/**
 * « Ajouter "X" au dictionnaire ? » après que la personne a corrigé un mot écrit
 * par Voice. Le message vient de Rust, en français ; Ajouter l'enregistre comme appris.
 */
const SuggestionCard: React.FC<{ suggestion: DictionarySuggestion; onDone: () => void }> = ({ suggestion, onDone }) => {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const accept = async () => {
    setBusy(true);
    try {
      const result = await commands.dictionaryAcceptSuggestion(suggestion.word, suggestion.replacementOf);
      if (result.status === "error") setProblem(result.error);
      else onDone();
    } catch (e) {
      console.warn("Failed to accept a dictionary suggestion:", e);
      setProblem(t("overlay.suggestion.failed"));
    } finally {
      setBusy(false);
    }
  };
  const text = suggestion.message.trim() || t("overlay.suggestion.fallback", { word: suggestion.word });
  return (
    <div data-hit className="vbar-note vbar-suggest" role="alertdialog" aria-label={t("overlay.suggestion.label")}>
      <p className="vbar-suggest-text" title={problem ?? text}>
        {problem ?? text}
      </p>
      <div className="vbar-suggest-actions">
        <button type="button" className="vbar-suggest-ignore" onClick={onDone}>
          {t("overlay.suggestion.ignore")}
        </button>
        <button type="button" className="vbar-suggest-add" disabled={busy} onClick={() => void accept()}>
          {t("overlay.suggestion.add")}
        </button>
      </div>
    </div>
  );
};

const RecordingOverlay: React.FC = () => {
  const { t } = useTranslation();
  const [state, dispatch] = useReducer(barReducer, initialBarState);
  const [levels, setLevels] = useState<number[]>(() => Array(LEVELS).fill(0));
  const [now, setNow] = useState(() => Date.now());
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState<"top" | "bottom">("bottom");
  const [binding, setBinding] = useState("ctrl+super");
  const smoothed = useRef<number[]>(Array(LEVELS).fill(0));
  const stage = useRef<HTMLDivElement>(null);
  const sentAreas = useRef<HitArea[] | null>(null);
  const lastNotice = useRef<Notice | null>(null);

  useEffect(() => {
    const readSettings = () =>
      commands
        .getAppSettings()
        .then((r) => {
          if (r.status !== "ok") return;
          setPosition(r.data.overlay_position === "top" ? "top" : "bottom");
          setBinding(r.data.bindings?.transcribe?.current_binding ?? "ctrl+super");
        })
        .catch(() => undefined);

    const resetWave = () => {
      smoothed.current = Array(LEVELS).fill(0);
      setLevels(smoothed.current);
    };

    // Une fenêtre qui s'ouvre en pleine dictée demande où en est la barre.
    void commands
      .overlayGetState()
      .then((payload) => {
        if (payload.state !== "idle" || payload.message) dispatch({ type: "overlayState", payload, now: Date.now() });
      })
      .catch(() => undefined);

    const offs = Promise.all([
      listen(EVENTS.overlayState, (event) => {
        const payload = parseOverlayState(event.payload);
        if (!payload) return;
        if (payload.state === "recording") resetWave();
        dispatch({ type: "overlayState", payload, now: Date.now() });
        void readSettings();
      }),
      listen<string>("show-overlay", (event) => {
        const kind = String(event.payload);
        if (kind === "recording" || kind === "streaming") resetWave();
        if (kind === "notice" || kind === "live_notice") {
          const notice = lastNotice.current;
          if (notice) {
            dispatch({ type: "notice", level: "error", text: t(noticeTitleKey(notice)), now: Date.now() });
            return;
          }
        }
        dispatch({ type: "legacyShow", payload: kind, now: Date.now() });
        void readSettings();
      }),
      listen("hide-overlay", () => dispatch({ type: "legacyHide" })),
      listen("recording-ready", () => dispatch({ type: "recordingReady", now: Date.now() })),
      listen<Notice>("overlay-notice", (event) => {
        lastNotice.current = event.payload;
        const level = event.payload.level === "error" ? "error" : "warning";
        dispatch({ type: "notice", level, text: t(noticeTitleKey(event.payload)), now: Date.now() });
      }),
      events.dictionarySuggestion.listen((event) =>
        dispatch({ type: "suggestion", suggestion: event.payload, now: Date.now() }),
      ),
      listen<number[]>(EVENTS.micLevel, (event) => {
        smoothed.current = smoothLevels(smoothed.current, event.payload);
        setLevels(smoothed.current);
      }),
    ]);
    return () => {
      void offs.then((list) => list.forEach((off) => off()));
    };
  }, [t]);

  // Une seule horloge pour le chrono et l'expiration des erreurs et des notifications.
  const ticking = state.visible && (state.phase === "recording" || state.phase === "error");
  useEffect(() => {
    if (!ticking && !state.notification && !state.suggestion) return;
    const id = setInterval(() => {
      const at = Date.now();
      setNow(at);
      dispatch({ type: "tick", now: at });
    }, 250);
    return () => clearInterval(id);
  }, [ticking, state.notification, state.suggestion]);

  // Seules la pilule et la notification prennent la souris ; le reste de la
  // fenêtre de 300×120 laisse passer les clics. Renvoyé à chaque déplacement ou redimensionnement.
  useLayoutEffect(() => {
    const send = () => {
      const boxes = [...(stage.current?.querySelectorAll<HTMLElement>("[data-hit]") ?? [])].map((el) =>
        el.getBoundingClientRect(),
      );
      const areas = hitAreasOf(boxes);
      if (sentAreas.current && sameAreas(sentAreas.current, areas)) return;
      sentAreas.current = areas;
      void commands.overlaySetHitAreas(areas).catch(() => undefined);
    };
    send();
    const observer = new ResizeObserver(send);
    stage.current?.querySelectorAll("[data-hit]").forEach((el) => observer.observe(el));
    window.addEventListener("resize", send);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", send);
    };
  }, [state.visible, state.phase, state.notification, state.suggestion, open, position]);

  // Clic droit sur la pilule : « Masquer une heure », « Ouvrir Voice ».
  const contextMenu = (event: React.MouseEvent) => {
    event.preventDefault();
    void commands.overlayShowContextMenu().catch(() => undefined);
  };

  if (!state.visible && !state.notification && !state.suggestion) return null;

  const keys = shortcutText(binding).replace(/\+/g, " + ");
  const hint = t("overlay.idle", { keys });
  let pill: React.ReactNode = null;

  if (state.visible) {
    switch (state.phase) {
      case "idle":
        // Une carte de suggestion prend la place de la pilule au repos pendant ses 10 s.
        if (state.suggestion) break;
        pill = (
          <button
            type="button"
            data-hit
            onContextMenu={contextMenu}
            className="vbar-idle-zone"
            aria-label={hint}
            onMouseEnter={() => setOpen(true)}
            onMouseLeave={() => setOpen(false)}
            onFocus={() => setOpen(true)}
            onBlur={() => setOpen(false)}
            onClick={() => void dictationStart().catch((e: unknown) => console.warn("Failed to start:", e))}
          >
            <span className={`vbar vbar--idle ${open ? "is-open" : ""}`}>
              <span className="vbar-label">{hint}</span>
            </span>
          </button>
        );
        break;
      case "recording": {
        const waiting = state.startedAt === null;
        // Reflète les tranches autour du centre pour que l'onde se lise comme une seule voix.
        const half = Math.ceil(BARS / 2);
        const bars = Array.from({ length: BARS }, (_, i) => levels[Math.abs(i - (half - 1))] ?? 0);
        pill = (
          <div
            data-hit
            onContextMenu={contextMenu}
            className="vbar vbar--recording"
            role="status"
            aria-label={state.commandMode ? t("overlay.listeningCommand") : t("overlay.listening")}
          >
            <button
              type="button"
              className="vbar-round"
              aria-label={t("overlay.cancel")}
              title={t("overlay.cancel")}
              onClick={() => void dictationCancel().catch((e: unknown) => console.warn("Failed to cancel:", e))}
            >
              <X size={15} strokeWidth={1.75} aria-hidden="true" />
            </button>
            {state.commandMode && (
              <span className="vbar-command" title={t("overlay.commandMode")} aria-hidden="true">
                <WandSparkles size={14} strokeWidth={1.75} />
              </span>
            )}
            <span className={`vbar-wave ${waiting ? "is-waiting" : ""}`} aria-hidden="true">
              {bars.map((v, i) => (
                <i key={i} style={{ height: `${Math.round(4 + Math.pow(v, 0.7) * 20)}px` }} />
              ))}
            </span>
            <span className="vbar-time" aria-hidden="true">
              {formatTimer(elapsedSeconds(state, now))}
            </span>
            <button
              type="button"
              className="vbar-round vbar-round--stop"
              aria-label={t("overlay.stop")}
              title={t("overlay.stop")}
              onClick={() => void dictationStop().catch((e: unknown) => console.warn("Failed to stop:", e))}
            >
              <Check size={16} strokeWidth={2} aria-hidden="true" />
            </button>
          </div>
        );
        break;
      }
      case "transcribing":
      case "formatting": {
        const label = state.phase === "formatting" ? t("overlay.formatting") : t("overlay.transcribing");
        pill = (
          <div data-hit onContextMenu={contextMenu} className={`vbar vbar--${state.phase}`} role="status" aria-label={label}>
            <span className="vbar-dots" aria-hidden="true">
              <i />
              <i />
              <i />
            </span>
            <span className="vbar-label">{label}</span>
            <button
              type="button"
              className="vbar-round"
              aria-label={t("overlay.cancel")}
              title={t("overlay.cancel")}
              onClick={() => void dictationCancel().catch((e: unknown) => console.warn("Failed to cancel:", e))}
            >
              <X size={15} strokeWidth={1.75} aria-hidden="true" />
            </button>
          </div>
        );
        break;
      }
      case "error": {
        const message = state.message ?? t("overlay.error");
        pill = (
          <div data-hit onContextMenu={contextMenu} className="vbar vbar--error" role="alert">
            <span className="vbar-alert" aria-hidden="true">
              <TriangleAlert size={15} strokeWidth={1.75} />
            </span>
            <span className="vbar-label" title={message}>
              {message}
            </span>
            <button
              type="button"
              className="vbar-round"
              aria-label={t("overlay.dismiss")}
              title={t("overlay.dismiss")}
              onClick={() => {
                dispatch({ type: "dismissError" });
                void commands.dismissOverlayNotice().catch(() => undefined);
              }}
            >
              <X size={15} strokeWidth={1.75} aria-hidden="true" />
            </button>
          </div>
        );
        break;
      }
    }
  }

  return (
    <div ref={stage} className={`vbar-stage ${position} is-visible`}>
      {state.suggestion && (
        <SuggestionCard suggestion={state.suggestion} onDone={() => dispatch({ type: "dismissSuggestion" })} />
      )}
      {state.notification && (
        <div data-hit className="vbar-note" role="status">
          {state.notification.text}
        </div>
      )}
      {pill}
    </div>
  );
};

export default RecordingOverlay;
