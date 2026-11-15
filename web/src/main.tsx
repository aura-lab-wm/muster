import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@fontsource/fira-sans/latin-400.css";
import "@fontsource/fira-sans/latin-500.css";
import "@fontsource/fira-sans/latin-600.css";
import "@fontsource/fira-sans/latin-700.css";
import "@fontsource/fira-sans/latin-400-italic.css";
import App from "./App";
import "./styles/tokens.css";
import "./styles/base.css";
import "./styles/chrome.css";
import "./styles/sessions.css";
import "./styles/start.css";
import "./styles/routes.css";
import "./styles/fleet.css";
import "./styles/money.css";
import "./styles/doctor.css";

createRoot(document.getElementById("root") as HTMLElement).render(<StrictMode><App /></StrictMode>);
