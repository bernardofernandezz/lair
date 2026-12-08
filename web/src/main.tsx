import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";
import { App } from "./App";
import { applyTheme, langOf, loadLang, loadTheme } from "./storage";
import { setLocale } from "./i18n";

applyTheme(loadTheme());
// The catalog loads first, so the UI never flashes English before its own language.
setLocale(langOf(loadLang())).then(() =>
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  ),
);
