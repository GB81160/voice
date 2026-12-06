import React, { useRef } from "react";
import { useTranslation } from "react-i18next";
import { RotateCcw } from "lucide-react";
import { Button, IconButton } from "@/components/ui/Button";
import { Keys } from "@/components/ui/Keys";
import { usePressAway } from "@/hooks/usePressAway";
import { useSettings } from "@/hooks/useSettings";
import { useShortcutCapture } from "@/hooks/useShortcutCapture";
import { shortcutText } from "./labels";

/**
 * Les touches d'un raccourci avec Modifier et Réinitialiser. Pendant la capture, les touches
 * tenues jusque-là s'affichent ; les relâcher enregistre le nouveau raccourci, Échap ou un clic
 * ailleurs annule.
 */
export const ShortcutField: React.FC<{ bindingId: string; name: string }> = ({
  bindingId,
  name,
}) => {
  const { t } = useTranslation();
  const { getSetting, resetBinding, isUpdating } = useSettings();
  const { capturing, partial, start, cancel } = useShortcutCapture(bindingId, {
    escapeCancels: bindingId !== "cancel",
  });
  const box = useRef<HTMLDivElement>(null);
  usePressAway(capturing, box, cancel);

  const binding = getSetting("bindings")?.[bindingId];
  const current = binding?.current_binding ?? "";
  const isDefault = !binding || binding.current_binding === binding.default_binding;

  if (capturing) {
    return (
      <div ref={box} className="flex items-center gap-u3" role="status">
        <span className="min-w-[120px] rounded-control border border-dashed border-accent-line bg-accent-soft px-u3 py-[7px] text-center font-medium">
          {partial ? shortcutText(partial) : t("shortcut.pressKeys")}
        </span>
        <Button variant="quiet" small onClick={cancel}>
          {t("common.cancel")}
        </Button>
      </div>
    );
  }

  return (
    <div className="flex items-center gap-u3">
      <Keys binding={current} />
      <Button
        small
        onClick={() => start()}
        aria-label={t("shortcut.changeNamed", { name, keys: shortcutText(current) })}
      >
        {t("shortcut.change")}
      </Button>
      <IconButton
        label={t("shortcut.resetNamed", { name })}
        disabled={isDefault || isUpdating(`binding_${bindingId}`)}
        onClick={() => resetBinding(bindingId)}
      >
        <RotateCcw size={16} strokeWidth={1.5} aria-hidden="true" />
      </IconButton>
    </div>
  );
};
