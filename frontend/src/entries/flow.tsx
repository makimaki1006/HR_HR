import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { FlowApp } from "../screens/flow/FlowScreen";
import "../styles/app.css";
// 見た目は案件管理と同じ部品・同じ色（新しい飾りは足さない）。
import "../screens/job-copy/job-copy.css";
import "../screens/job-copy/home.css";
import "../screens/flow/flow.css";

// /app/flow (やること)。The Rust HTML shell provides <div id="app-root">.
const rootElement = document.getElementById("app-root");
if (rootElement) {
  document.title = "やること";
  createRoot(rootElement).render(
    <StrictMode>
      <FlowApp />
    </StrictMode>,
  );
}
