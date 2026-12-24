import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { ProactiveScreen } from "../screens/proactive/ProactiveScreen";
import "../screens/ask/ask.css";
import "../screens/proactive/proactive.css";

// /app/proactive (先回りの提案)。The Rust HTML shell provides <div id="app-root">.
const rootElement = document.getElementById("app-root");
if (rootElement) {
  document.title = "先回りの提案";
  createRoot(rootElement).render(
    <StrictMode>
      <ProactiveScreen />
    </StrictMode>,
  );
}
