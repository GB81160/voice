import React, { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, Copy } from "lucide-react";
import { Button, IconButton } from "@/components/ui/Button";
import { copyToClipboard } from "@/lib/clipboard";
import { notify } from "@/stores/noticeStore";

/** Copie en un clic ; l'icône devient une coche un instant. */
export const useCopy = (text: string) => {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout>>();
  useEffect(() => () => clearTimeout(timer.current), []);
  const copy = async () => {
    if (await copyToClipboard(text)) {
      setCopied(true);
      clearTimeout(timer.current);
      timer.current = setTimeout(() => setCopied(false), 1500);
    } else {
      notify({ title: t("common.copyFailed") });
    }
  };
  return { copied, copy };
};

export const CopyButton: React.FC<{ text: string; label?: string; withText?: boolean }> = ({
  text,
  label,
  withText = false,
}) => {
  const { t } = useTranslation();
  const { copied, copy } = useCopy(text);
  const icon = copied ? (
    <Check size={16} strokeWidth={1.5} aria-hidden="true" />
  ) : (
    <Copy size={16} strokeWidth={1.5} aria-hidden="true" />
  );
  if (withText) {
    return (
      <Button small icon={icon} onClick={() => void copy()} disabled={!text}>
        {copied ? t("common.copied") : (label ?? t("common.copy"))}
      </Button>
    );
  }
  return (
    <IconButton label={copied ? t("common.copied") : (label ?? t("common.copy"))} onClick={() => void copy()}>
      {icon}
    </IconButton>
  );
};
