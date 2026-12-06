import React from "react";
import ReactDOM from "react-dom/client";
import "@fontsource/poppins/latin-500.css";
import "@/styles/charte.css";
import RecordingOverlay from "./RecordingOverlay";
import "@/i18n";

// La barre flotte au-dessus des autres apps : un clic droit égaré ne doit pas ouvrir le
// menu par défaut de la webview (Actualiser, Enregistrer sous, Imprimer…). Gardé en dev pour Inspecter.
if (import.meta.env.PROD) {
  window.addEventListener("contextmenu", (e) => e.preventDefault());
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <RecordingOverlay />
  </React.StrictMode>,
);
