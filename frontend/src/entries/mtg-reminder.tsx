import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { MtgReminderScreen } from "../screens/mtg-reminder/MtgReminderScreen";
import "../screens/ask/ask.css";
import "../screens/mtg-reminder/mtg-reminder.css";

// /app/mtg-reminder (MTG の前に、前回までに決まったことを見る)。The Rust HTML shell provides <div id="app-root">.
const rootElement = document.getElementById("app-root");
if (rootElement) {
  document.title = "MTG の前に";
  createRoot(rootElement).render(
    <StrictMode>
      <MtgReminderScreen />
    </StrictMode>,
  );
}
