import React from "react";
import ReactDOM from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";
import App from "./App";
import SnipasteOverlay from "./screens/SnipasteOverlay";
import PinWindow from "./screens/PinWindow";
import ScrollFrame from "./screens/ScrollFrame";
import ScrollHud from "./screens/ScrollHud";
import ScrollPreview from "./screens/ScrollPreview";
import "./index.css";

async function bootstrap() {
  const windowLabel = getCurrentWindow().label;

  let AppComponent = App;

  if (windowLabel.startsWith("snipaste-overlay")) {
    // 多屏会话每屏一个窗口：snipaste-overlay-{i}
    AppComponent = SnipasteOverlay;
  } else if (windowLabel.startsWith("pin-")) {
    // 贴图数据由 PinWindow 按 label 向 Rust 侧取回
    AppComponent = PinWindow;
  } else if (windowLabel === "scroll-frame") {
    document.documentElement.style.background = "transparent";
    document.body.style.background = "transparent";
    AppComponent = ScrollFrame;
  } else if (windowLabel === "scroll-hud") {
    document.documentElement.style.background = "transparent";
    document.body.style.background = "transparent";
    AppComponent = ScrollHud;
  } else if (windowLabel === "scroll-preview") {
    AppComponent = ScrollPreview;
  }

  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <AppComponent />
    </React.StrictMode>
  );
}

bootstrap();
