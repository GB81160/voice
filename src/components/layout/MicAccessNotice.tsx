import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { MicOff } from "lucide-react";
import { commands } from "@/bindings";
import { Button } from "../ui/Button";
import { Notice } from "../ui/Card";

/** Si Windows bloque le micro pour les applications de bureau. */
export const useMicDenied = () => {
  const [denied, setDenied] = useState(false);
  useEffect(() => {
    const check = () =>
      commands
        .getWindowsMicrophonePermissionStatus()
        .then((s) => setDenied(s.supported && s.overall_access === "denied"))
        .catch(() => setDenied(false));
    check();
    // Revenir des Paramètres Windows relance la vérification.
    window.addEventListener("focus", check);
    return () => window.removeEventListener("focus", check);
  }, []);
  return denied;
};

/** Affiché tant que Windows refuse le micro, avec un moyen d'y remédier. */
export const MicAccessNotice: React.FC = () => {
  const { t } = useTranslation();
  const denied = useMicDenied();
  if (!denied) return null;
  return (
    <Notice tone="danger" icon={<MicOff size={18} strokeWidth={1.5} aria-hidden="true" />}>
      <p className="font-semibold">{t("micAccess.title")}</p>
      <p className="mt-[2px]">{t("micAccess.body")}</p>
      <Button small className="mt-u3" onClick={() => commands.openMicrophonePrivacySettings()}>
        {t("micAccess.open")}
      </Button>
    </Notice>
  );
};
