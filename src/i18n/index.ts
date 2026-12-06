import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import fr from "./locales/fr/translation.json";

/**
 * Voice ne parle que français : une seule ressource, aucune détection de
 * langue, aucun changement de langue à l'exécution.
 */
export const APP_LANGUAGE = "fr";

i18n.use(initReactI18next).init({
  resources: { [APP_LANGUAGE]: { translation: fr } },
  lng: APP_LANGUAGE,
  fallbackLng: APP_LANGUAGE,
  supportedLngs: [APP_LANGUAGE],
  interpolation: {
    escapeValue: false, // React échappe déjà les valeurs
  },
  react: {
    useSuspense: false,
  },
});

document.documentElement.lang = APP_LANGUAGE;
document.documentElement.dir = "ltr";

export default i18n;
