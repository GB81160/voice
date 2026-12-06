import React from "react";
import ReactDOM from "react-dom/client";
// Poppins embarquée (OFL, licence dans docs/licences/) : aucune requête réseau.
import "@fontsource/poppins/latin-400.css";
import "@fontsource/poppins/latin-500.css";
import "@fontsource/poppins/latin-600.css";
import App from "./App";
import "./i18n";
import { useModelStore } from "./stores/modelStore";
import { useNoticeStore } from "./stores/noticeStore";

useModelStore.getState().initialize();
useNoticeStore.getState().initialize();

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
