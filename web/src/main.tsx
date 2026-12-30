import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./styles/tokens.css";
import "./styles/console.css";
import "./styles/pins.css";
import "./styles/schedules.css";
import "./styles/skills.css";
import "./styles/attachments.css";
import "./styles/broadcast.css";
import "./styles/sandboxes.css";
import "./styles/progress.css";
import { installExternalLinkHandler } from "./api/externalLink";
import { App } from "./App";
import { watchTyping } from "./lib/typingPause";

installExternalLinkHandler();
watchTyping(document);

const rootEl = document.getElementById("root");
if (rootEl) {
  createRoot(rootEl).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}
