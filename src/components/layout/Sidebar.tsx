import React from "react";
import { useTranslation } from "react-i18next";
import { Settings } from "lucide-react";
import { VoiceLogo } from "../brand/VoiceLogo";
import { HelpMenu } from "./HelpMenu";
import { MAIN_NAV, MODELS_NAV, type NavItem, type ScreenId } from "./navigation";

interface SidebarProps {
  active: ScreenId;
  onSelect: (id: ScreenId) => void;
  onOpenSettings: () => void;
  settingsOpen: boolean;
}

const itemClass = (active: boolean) =>
  `relative flex w-full cursor-pointer items-center gap-u3 rounded-control px-u3 py-[8px] text-start font-medium transition-colors ${
    active
      ? "bg-accent-soft text-ink shadow-[inset_3px_0_0_var(--ubd-accent-line)]"
      : "text-muted hover:bg-accent-soft hover:text-ink"
  }`;

const NavButton: React.FC<{ item: NavItem; active: boolean; onSelect: (id: ScreenId) => void }> = ({
  item,
  active,
  onSelect,
}) => {
  const { t } = useTranslation();
  const Icon = item.icon;
  return (
    <li>
      <button
        type="button"
        aria-current={active ? "page" : undefined}
        onClick={() => onSelect(item.id)}
        className={itemClass(active)}
      >
        <Icon size={18} strokeWidth={1.5} aria-hidden="true" />
        <span className="truncate">{t(item.labelKey)}</span>
      </button>
    </li>
  );
};

/** Le logo en haut, les écrans du quotidien, puis modèles, réglages et aide en bas. */
export const Sidebar: React.FC<SidebarProps> = ({ active, onSelect, onOpenSettings, settingsOpen }) => {
  const { t } = useTranslation();
  return (
    <nav
      aria-label={t("nav.label")}
      className="flex h-full w-[220px] shrink-0 flex-col border-e border-line bg-paper px-u4 pt-u6 pb-u4"
    >
      <div className="px-u3 pb-u6">
        <VoiceLogo />
      </div>
      <ul className="flex flex-col gap-[3px]">
        {MAIN_NAV.map((item) => (
          <NavButton key={item.id} item={item} active={item.id === active} onSelect={onSelect} />
        ))}
      </ul>
      <ul className="mt-auto flex flex-col gap-[3px] border-t border-line pt-u3">
        <NavButton item={MODELS_NAV} active={active === "models"} onSelect={onSelect} />
        <li>
          <button
            type="button"
            aria-haspopup="dialog"
            aria-expanded={settingsOpen}
            onClick={onOpenSettings}
            className={itemClass(false)}
          >
            <Settings size={18} strokeWidth={1.5} aria-hidden="true" />
            <span className="truncate">{t("nav.settings")}</span>
          </button>
        </li>
        <li>
          <HelpMenu itemClass={itemClass(false)} />
        </li>
      </ul>
    </nav>
  );
};
