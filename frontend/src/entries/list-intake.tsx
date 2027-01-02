import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { ListIntakeScreen } from "../screens/flow/ListIntake";
import { PhoneCandidates } from "../screens/flow/PhoneCandidates";
import "../styles/app.css";
import "../screens/flow/list-intake.css";

// /app/list-intake (リストの受け取りと配る案)。The Rust HTML shell provides <div id="app-root">.
const rootElement = document.getElementById("app-root");
if (rootElement) {
  document.title = "リストの受け取りと配る案";
  createRoot(rootElement).render(
    <StrictMode>
      <ListIntakeScreen />
      <PhoneCandidates />
    </StrictMode>,
  );
}
