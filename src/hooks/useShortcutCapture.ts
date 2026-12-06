import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { useTranslation } from "react-i18next";
import { notify } from "@/stores/noticeStore";
import { commands } from "@/bindings";
import { useSettings } from "@/hooks/useSettings";
import { getKeyName, MODIFIERS, normalizeKey } from "@/lib/utils/keyboard";

interface ShortcutKeyEvent {
  modifiers: string[];
  key: string | null;
  is_key_down: boolean;
  hotkey_string: string;
}

/**
 * Enregistre un nouveau raccourci, soit par les événements du hook clavier du
 * back, soit par ceux de cette fenêtre, raccourcis suspendus. `inert`
 * enregistre sans sauvegarder ; `escapeCancels` fait d'Échap une sortie au lieu
 * d'une touche.
 */
export const useShortcutCapture = (
  bindingId: string,
  {
    onDone,
    inert = false,
    escapeCancels = false,
  }: { onDone?: () => void; inert?: boolean; escapeCancels?: boolean } = {},
) => {
  const { t } = useTranslation();
  const { getSetting, updateBinding } = useSettings();
  const keyboardHook =
    !inert && getSetting("keyboard_implementation") === "keyboard_hook";
  const [capturing, setCapturing] = useState(false);
  const [partial, setPartial] = useState("");
  const onDoneRef = useRef(onDone);
  onDoneRef.current = onDone;

  // Ce que la capture retient côté back, libéré à la fin ou au démontage.
  const held = useRef<"keyboardHook" | "bindings" | null>(null);
  const release = useCallback(async () => {
    const was = held.current;
    held.current = null;
    if (was === "keyboardHook")
      await commands.stopShortcutRecording().catch(console.error);
    else if (was === "bindings")
      await commands.resumeAllBindings().catch(console.error);
  }, []);
  useEffect(
    () => () => {
      release();
    },
    [release],
  );

  const finish = useCallback(async () => {
    setCapturing(false);
    setPartial("");
    await release();
    onDoneRef.current?.();
  }, [release]);

  const commit = useCallback(
    async (binding: string) => {
      try {
        if (!inert) await updateBinding(bindingId, binding);
      } catch (error) {
        console.error("Failed to change binding:", error);
        notify({
          title: t("shortcut.errors.set", {
            error: error instanceof Error ? error.message : String(error),
          }),
        });
      }
      await finish();
    },
    [bindingId, finish, inert, t, updateBinding],
  );

  /** Se résout en indiquant si la capture a commencé. */
  const start = useCallback(async () => {
    if (held.current) return false;
    if (keyboardHook) {
      const result = await commands
        .startShortcutRecording(bindingId)
        .catch((error) => ({ status: "error" as const, error: String(error) }));
      if (result.status === "error") {
        notify({
          title: t("shortcut.errors.set", { error: result.error }),
        });
        return false;
      }
      held.current = "keyboardHook";
    } else if (!inert) {
      await commands.suspendAllBindings().catch(console.error);
      held.current = "bindings";
    }
    setPartial("");
    setCapturing(true);
    return true;
  }, [bindingId, keyboardHook, inert, t]);

  const cancel = useCallback(() => {
    if (capturing) finish();
  }, [capturing, finish]);

  useEffect(() => {
    if (!capturing || !escapeCancels) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      finish();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [capturing, escapeCancels, finish]);

  // Hook clavier : le back signale les touches pendant l'enregistrement.
  useEffect(() => {
    if (!capturing || !keyboardHook) return;
    let keyed = "";
    let modifierOnly = "";
    let stopped = false;
    const pending = listen<ShortcutKeyEvent>("shortcut-key-event", (event) => {
      if (stopped) return;
      const { hotkey_string, is_key_down, key, modifiers } = event.payload;
      if (is_key_down && hotkey_string) {
        if (key) keyed = hotkey_string;
        else modifierOnly = hotkey_string;
        setPartial(hotkey_string);
      } else if (!is_key_down && key) {
        // Enregistre la combinaison avec sa touche, jamais des modificateurs seuls (cela écrasait des raccourcis).
        const binding = keyed || hotkey_string;
        if (binding) {
          stopped = true;
          commit(binding);
        }
      } else if (!is_key_down && !key && !modifiers.length && !keyed) {
        if (modifierOnly) {
          stopped = true;
          commit(modifierOnly);
        }
      }
    });
    return () => {
      stopped = true;
      pending.then((unlisten) => unlisten());
    };
  }, [capturing, keyboardHook, commit]);

  // Raccourcis Tauri : les événements clavier de cette fenêtre.
  useEffect(() => {
    if (!capturing || keyboardHook) return;
    const pressed = new Set<string>();
    const recorded: string[] = [];
    const onDown = (e: KeyboardEvent) => {
      if (escapeCancels && e.key === "Escape") return;
      e.preventDefault();
      const key = normalizeKey(getKeyName(e));
      pressed.add(key);
      if (!recorded.includes(key)) recorded.push(key);
      setPartial(recorded.join("+"));
    };
    const onUp = (e: KeyboardEvent) => {
      e.preventDefault();
      pressed.delete(normalizeKey(getKeyName(e)));
      if (pressed.size || !recorded.length) return;
      const sorted = [...recorded].sort(
        (a, b) => +!MODIFIERS.includes(a) - +!MODIFIERS.includes(b),
      );
      commit(sorted.join("+"));
    };
    window.addEventListener("keydown", onDown);
    window.addEventListener("keyup", onUp);
    return () => {
      window.removeEventListener("keydown", onDown);
      window.removeEventListener("keyup", onUp);
    };
  }, [capturing, keyboardHook, commit, escapeCancels]);

  return { capturing, partial, start, cancel };
};
