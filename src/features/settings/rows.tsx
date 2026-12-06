import React from "react";
import type { AppSettings } from "@/bindings";
import { Select, SettingRow, type SelectOption } from "@/components/ui/SettingRow";
import { Switch } from "@/components/ui/Switch";
import { useSettings } from "@/hooks/useSettings";

/** Les réglages dont la valeur est un booléen. */
type BooleanKey = {
  [K in keyof AppSettings]-?: NonNullable<AppSettings[K]> extends boolean ? K : never;
}[keyof AppSettings];

/** Une ligne de réglage avec un interrupteur lié à un réglage booléen. */
export const ToggleRow: React.FC<{
  setting: BooleanKey;
  title: string;
  description?: string;
  disabled?: boolean;
  /** Affiché quand le réglage n'est pas encore chargé. */
  fallback?: boolean;
}> = ({ setting, title, description, disabled = false, fallback = false }) => {
  const { getSetting, updateSetting, isUpdating } = useSettings();
  const checked = getSetting(setting) ?? fallback;
  return (
    <SettingRow title={title} description={description} disabled={disabled}>
      {({ labelId, descriptionId }) => (
        <Switch
          checked={checked}
          labelledBy={labelId}
          describedBy={descriptionId}
          disabled={disabled || isUpdating(setting)}
          onChange={(next) => updateSetting(setting, next)}
        />
      )}
    </SettingRow>
  );
};

/** Une ligne de réglage avec un select natif. */
export function SelectRow<T extends string>({
  title,
  description,
  value,
  options,
  onChange,
  disabled = false,
}: {
  title: string;
  description?: string;
  value: T;
  options: SelectOption<T>[];
  onChange: (value: T) => void;
  disabled?: boolean;
}) {
  return (
    <SettingRow title={title} description={description} disabled={disabled}>
      {({ labelId, descriptionId }) => (
        <Select
          value={value}
          options={options}
          onChange={onChange}
          labelledBy={labelId}
          describedBy={descriptionId}
          disabled={disabled}
        />
      )}
    </SettingRow>
  );
}
