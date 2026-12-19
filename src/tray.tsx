import { createRoot } from "react-dom/client";
import { Channel, invoke } from "@tauri-apps/api/core";
import { ArrowUpRight, ChevronRight, Power, Radio, RefreshCw } from "lucide-react";
import { Avatar } from "./components/ui";
import { applyAppearance, readAppearanceSettings } from "./lib/appearance";
import "./styles.css";
import "./tray.css";

interface TrayMenu {
  message: string | null;
  entries: { id: string; name: string; avatar: string | null; enabled: boolean }[];
}

function act(id: string) {
  void invoke("tray_action", { id });
}

function TrayPanel({ message, entries }: TrayMenu) {
  return (
    <nav className="context-menu tray-panel" aria-label="推历托盘菜单">
      <div className="tray-caption">
        <Radio size={15} />
        正在直播
        {!message && <span>{entries.length}</span>}
      </div>
      <div className="tray-rooms">
        {entries.length === 0 && <div className="tray-empty">{message ?? "暂无主播正在直播"}</div>}
        {entries.map(({ id, name, avatar, enabled }) => (
          <button
            key={id}
            className="tray-room"
            disabled={!enabled}
            onClick={() => act(id)}
            title={enabled ? "进入直播间 · " + name : name + " · 暂无直播间链接"}
          >
            <Avatar size="sm" name={name} url={avatar ?? ""} live />
            <span className="mini-creator-name">{name}</span>
            {enabled && <ChevronRight size={15} />}
          </button>
        ))}
      </div>
      <div className="tray-divider" />
      <div className="tray-actions">
        <button onClick={() => act("open")} title="打开推历 OshiCal"><ArrowUpRight size={16} />打开</button>
        <button onClick={() => act("refresh")} title="立即刷新"><RefreshCw size={15} />刷新</button>
        <button className="tray-quit" onClick={() => act("quit")}><Power size={15} />退出</button>
      </div>
    </nav>
  );
}

function syncAppearance() {
  // A native backdrop would fill the transparent corners of the popup window.
  applyAppearance(readAppearanceSettings(), { nativeMaterial: false });
}

window.addEventListener("storage", syncAppearance);
window.addEventListener("focus", () => {
  syncAppearance();
  document.querySelector(".tray-rooms")?.scrollTo(0, 0);
  if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
});
window.addEventListener("contextmenu", (event) => event.preventDefault());
window.addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    act("dismiss");
    return;
  }
  if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
    const actions = Array.from(document.querySelectorAll<HTMLButtonElement>(".tray-actions button"));
    const current = actions.findIndex((button) => button === document.activeElement);
    if (current < 0) return;
    event.preventDefault();
    const step = event.key === "ArrowLeft" ? -1 : 1;
    actions[(current + step + actions.length) % actions.length].focus();
    return;
  }
  if (!["ArrowDown", "ArrowUp", "Home", "End", "Tab"].includes(event.key)) return;
  event.preventDefault();
  const buttons = Array.from(document.querySelectorAll<HTMLButtonElement>("button:enabled"));
  const current = buttons.findIndex((button) => button === document.activeElement);
  const backwards = event.key === "ArrowUp" || (event.key === "Tab" && event.shiftKey);
  const next = current < 0 ? (backwards ? buttons.length - 1 : 0)
    : (current + (backwards ? -1 : 1) + buttons.length) % buttons.length;
  buttons[event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1 : next]?.focus();
});
window.addEventListener("pointerdown", (event) => {
  if (event.target instanceof Element && !event.target.closest(".tray-panel")) act("dismiss");
});

syncAppearance();
const root = createRoot(document.getElementById("root")!);
const updates = new Channel<TrayMenu>();
updates.onmessage = (menu) => root.render(<TrayPanel {...menu} />);
void invoke("subscribe_tray", { updates });
