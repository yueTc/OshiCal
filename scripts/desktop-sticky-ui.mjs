// CI regression for the shared desktop sticky layout, using the production stylesheet.
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";

const require = createRequire(join(process.env.OSHICAL_UI_RUNTIME, "package.json"));
const { chromium } = require("playwright");
const browser = await chromium.launch();

try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 820 } });
  for (const pageName of ["schedule", "creators", "settings"]) {
    await page.setContent(`
      <div id="root">
        <div class="app-shell is-desktop">
          <div class="window-chrome"><div class="window-drag-region"></div></div>
          <aside class="sidebar"></aside>
          <main class="main-content">
            <div>
              <section class="page ${pageName}-page">
                <div class="sticky-page-header ${pageName}-sticky">
                  <header class="page-header"><h1>吸顶标题</h1></header>
                </div>
                <div style="height: 1800px">滚动内容</div>
              </section>
            </div>
          </main>
        </div>
      </div>`);
    await page.addStyleTag({ path: resolve("src/styles.css") });
    await page.evaluate(() => {
      Object.assign(document.documentElement.dataset, {
        appearanceShell: "tauri", appearancePlatform: "windows", appearanceNativeMaterial: "acrylic",
      });
      document.querySelector("main").scrollTop = 260;
    });
    for (const style of ["soft", "acrylic", "mica", "glass", "paper", "neon", "focus", "soft"]) {
      const layout = await page.evaluate((style) => {
        document.documentElement.dataset.appearanceStyle = style;
        const main = document.querySelector("main");
        const chrome = document.querySelector(".window-chrome");
        const sticky = document.querySelector(".sticky-page-header");
        const { left, width, top } = main.getBoundingClientRect();
        const chromeBottom = chrome.getBoundingClientRect().bottom;
        const aboveMain = document.elementsFromPoint(left + width / 2, chromeBottom - 1);
        return {
          chromeBottom, mainTop: top, scrollTop: main.scrollTop,
          stickyTop: sticky.getBoundingClientRect().top,
          headingTop: sticky.querySelector("h1").getBoundingClientRect().top,
          maskOpacity: getComputedStyle(sticky, "::before").opacity,
          contentInChrome: aboveMain.some((element) => main.contains(element)),
        };
      }, style);
      const context = `${pageName}/${style}`;
      assert.equal(layout.mainTop, layout.chromeBottom, `${context}: scrollport must start below the title bar`);
      assert.equal(layout.scrollTop, 260, `${context}: switching materials must preserve scroll`);
      assert.equal(layout.stickyTop, layout.mainTop, `${context}: header must pin to the scrollport`);
      assert.ok(layout.headingTop > layout.chromeBottom, `${context}: title must sit below the window controls`);
      assert.equal(layout.maskOpacity, "1", `${context}: pinned header must mask the scrolled content`);
      assert.equal(layout.contentInChrome, false, `${context}: page content must stay out of the title bar`);
    }
  }
} finally {
  await browser.close();
}
