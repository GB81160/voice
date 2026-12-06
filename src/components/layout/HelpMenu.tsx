import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { Info, Keyboard, LifeBuoy, Mic, RotateCcw } from "lucide-react";
import { Dialog } from "@/components/ui/Dialog";
import { Keys } from "@/components/ui/Keys";
import { Menu } from "@/components/ui/Menu";
import { ShortcutSentence } from "@/features/shortcut/ShortcutSentence";
import { useSettings } from "@/hooks/useSettings";
import { useAppNav } from "./AppNav";

const icon = (Icon: typeof Info) => <Icon size={16} strokeWidth={1.5} aria-hidden="true" />;

/** Les raccourcis, dans une petite fenêtre. */
const ShortcutsDialog: React.FC<{ open: boolean; onClose: () => void }> = ({ open, onClose }) => {
  const { t } = useTranslation();
  const { getSetting } = useSettings();
  const bindings = getSetting("bindings");
  const rows = [
    { label: t("help.shortcuts.dictate"), binding: bindings?.transcribe?.current_binding ?? "ctrl+super" },
    { label: t("help.shortcuts.cancel"), binding: bindings?.cancel?.current_binding ?? "escape" },
  ];
  return (
    <Dialog open={open} onClose={onClose} title={t("help.shortcuts.title")} description={<ShortcutSentence />}>
      <dl className="divide-y divide-line rounded-card border border-line">
        {rows.map((row) => (
          <div key={row.label} className="flex items-center justify-between gap-u4 px-u5 py-u3">
            <dt className="text-ink">{row.label}</dt>
            <dd>
              <Keys binding={row.binding} />
            </dd>
          </div>
        ))}
      </dl>
      <p className="mt-u4 text-muted">{t("help.shortcuts.change")}</p>
    </Dialog>
  );
};

/** "Aide" en bas de la barre latérale : un menu qui s'ouvre vers le haut. */
export const HelpMenu: React.FC<{ itemClass: string }> = ({ itemClass }) => {
  const { t } = useTranslation();
  const nav = useAppNav();
  const [shortcuts, setShortcuts] = useState(false);
  return (
    <>
      <Menu
        label={t("help.label")}
        placement="top-start"
        className="flex w-full"
        items={[
          { label: t("help.items.shortcuts"), icon: icon(Keyboard), onSelect: () => setShortcuts(true) },
          { label: t("help.items.microphone"), icon: icon(Mic), onSelect: () => nav.openSettings("general") },
          { label: t("help.items.replay"), icon: icon(RotateCcw), onSelect: nav.replayOnboarding },
          { label: t("help.items.about"), icon: icon(Info), onSelect: () => nav.openSettings("about") },
        ]}
        trigger={(props) => (
          <button type="button" {...props} className={itemClass}>
            <LifeBuoy size={18} strokeWidth={1.5} aria-hidden="true" />
            <span className="truncate">{t("nav.help")}</span>
          </button>
        )}
      />
      <ShortcutsDialog open={shortcuts} onClose={() => setShortcuts(false)} />
    </>
  );
};
