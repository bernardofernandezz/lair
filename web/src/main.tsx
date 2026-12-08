import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";
import { App } from "./App";
import { applyTheme, loadTheme } from "./storage";
import { lang } from "./i18n";

applyTheme(loadTheme());
document.documentElement.lang = lang === "pt" ? "pt-BR" : "en";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
