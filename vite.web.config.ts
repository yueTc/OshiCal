import { copyFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

// 产物里同时留一个 index.html：oshical-server 的静态回退固定找 index.html，
// 少了它访问站点根路径会 404（只能通过 /web.html 打开）。
function emitIndexHtml(): Plugin {
  return {
    name: "oshical-web-index-html",
    apply: "build",
    async closeBundle() {
      const outDir = fileURLToPath(new URL("./dist-web", import.meta.url));
      await copyFile(join(outDir, "web.html"), join(outDir, "index.html"));
    }
  };
}

// 多用户网页端的独立构建配置。
//
// 与桌面端（vite.config.ts / index.html / dist）完全分开：网页端入口是 web.html，
// 产物落在 dist-web/，由 oshical-server 以 OSHICAL_WEB_DIR 指向该目录托管。
//
// 开发时把 /api 代理到后端，是为了让浏览器认定「同源」：会话 Cookie 是
// SameSite=Lax，跨站请求根本不会带上它，前端会一直 401。
const apiTarget = process.env.OSHICAL_API_TARGET ?? "http://127.0.0.1:8787";

export default defineConfig({
  base: "/",
  plugins: [react(), emitIndexHtml()],
  clearScreen: false,
  server: {
    host: "127.0.0.1",
    port: 1421,
    strictPort: true,
    proxy: {
      "/api": { target: apiTarget, changeOrigin: false, ws: true }
    },
    watch: { ignored: ["**/src-tauri/**", "**/target/**", "**/crates/**"] }
  },
  resolve: {
    extensions: [".tsx", ".ts", ".jsx", ".js", ".json"]
  },
  build: {
    target: "es2022",
    outDir: "dist-web",
    emptyOutDir: true,
    rollupOptions: {
      input: { index: fileURLToPath(new URL("./web.html", import.meta.url)) }
    }
  }
});
