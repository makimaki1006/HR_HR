import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { AskScreen } from "../screens/ask/AskScreen";
import "../screens/ask/ask.css";

// /app/ask (日本語の質問に答える)。The Rust HTML shell provides <div id="app-root">.
const rootElement = document.getElementById("app-root");
if (rootElement) {
  document.title = "質問";
  createRoot(rootElement).render(
    <StrictMode>
      <AskScreen />
    </StrictMode>,
  );
}
