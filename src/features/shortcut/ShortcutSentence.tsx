import React from "react";
import { Trans } from "react-i18next";
import type { ShortcutActivation } from "@/bindings";
import { Keys } from "@/components/ui/Keys";
import { useSettings } from "@/hooks/useSettings";

/** La phrase du mode d'activation actuel, sous `shortcut.how.*`. */
export const howKey = (activation: ShortcutActivation | undefined): string => {
  switch (activation) {
    case "push_to_talk":
      return "shortcut.how.hold";
    case "hold_or_toggle":
      return "shortcut.how.both";
    default:
      return "shortcut.how.toggle";
  }
};

/** "Appuie sur [Ctrl][Win] pour dicter, encore une fois pour arrêter." */
export const ShortcutSentence: React.FC<{ className?: string }> = ({
  className = "",
}) => {
  const { getSetting } = useSettings();
  const binding = getSetting("bindings")?.transcribe?.current_binding ?? "";
  const cancel = getSetting("bindings")?.cancel?.current_binding ?? "";
  return (
    <p className={className}>
      <Trans
        i18nKey={howKey(getSetting("shortcut_activation"))}
        components={{
          keys: <Keys binding={binding} />,
          cancel: <Keys binding={cancel} />,
        }}
      />
    </p>
  );
};
