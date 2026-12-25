import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { FixFromMtgScreen } from "../screens/fix-from-mtg/FixFromMtgScreen";
import "../screens/fix-from-mtg/fix-from-mtg.css";

// /app/fix-from-mtg (MTG の文字起こしから求人の修正案)。The Rust HTML shell provides <div id="app-root">.
const rootElement = document.getElementById("app-root");
if (rootElement) {
  document.title = "MTGから求人の修正案";
  createRoot(rootElement).render(
    <StrictMode>
      <FixFromMtgScreen />
    </StrictMode>,
  );
}
