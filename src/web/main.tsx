/**
 * 网页端入口：挂载 `<App/>` 并引入网页端样式。
 *
 * 桌面端入口是 `src/main.tsx`，两者互不影响；`web.html` 只加载本文件。
 */

import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./App";
import "./web.css";

const container = document.getElementById("root");
if (!container) {
  throw new Error("网页端缺少 #root 挂载点，请检查 web.html");
}

createRoot(container).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
