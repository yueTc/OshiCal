/**
 * Cloudflare Turnstile 组件。
 *
 * 只有 `GET /auth-config` 返回 `captchaProvider === "turnstile"` 时才由调用方渲染；
 * 脚本按 `https://challenges.cloudflare.com/turnstile/v0/api.js` 动态注入，全局只注入一次。
 * 令牌有有效期且一次性，提交失败后由父组件调用 `resetKey` 变化强制重建 widget。
 */

import { useEffect, useRef, useState, type ReactNode } from "react";

const SCRIPT_ID = "cf-turnstile-script";
const SCRIPT_SRC = "https://challenges.cloudflare.com/turnstile/v0/api.js";

interface TurnstileApi {
  render: (
    container: HTMLElement,
    options: {
      sitekey: string;
      callback: (token: string) => void;
      "error-callback"?: () => void;
      "expired-callback"?: () => void;
      theme?: "light" | "dark" | "auto";
      language?: string;
    },
  ) => string;
  reset: (widgetId?: string) => void;
  remove: (widgetId: string) => void;
}

declare global {
  interface Window {
    turnstile?: TurnstileApi;
  }
}

let scriptPromise: Promise<void> | null = null;

/** 注入（或复用）Turnstile 脚本。 */
function loadTurnstile(): Promise<void> {
  if (window.turnstile) return Promise.resolve();
  if (scriptPromise) return scriptPromise;
  scriptPromise = new Promise<void>((resolve, reject) => {
    const existing = document.getElementById(SCRIPT_ID) as HTMLScriptElement | null;
    if (existing) {
      existing.addEventListener("load", () => resolve());
      existing.addEventListener("error", () => reject(new Error("验证码脚本加载失败")));
      return;
    }
    const script = document.createElement("script");
    script.id = SCRIPT_ID;
    script.src = SCRIPT_SRC;
    script.async = true;
    script.defer = true;
    script.addEventListener("load", () => resolve());
    script.addEventListener("error", () => reject(new Error("验证码脚本加载失败")));
    document.head.appendChild(script);
  });
  return scriptPromise;
}

export interface TurnstileProps {
  siteKey: string;
  onToken: (token: string | null) => void;
  /** 变化时重建 widget（提交失败、切换表单时使用）。 */
  resetKey?: number;
  theme?: "light" | "dark" | "auto";
}

export function Turnstile({ siteKey, onToken, resetKey = 0, theme = "auto" }: TurnstileProps): ReactNode {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const widgetIdRef = useRef<string | null>(null);
  const onTokenRef = useRef(onToken);
  onTokenRef.current = onToken;
  const [loadError, setLoadError] = useState<string | null>(null);

  useEffect(() => {
    let disposed = false;

    loadTurnstile()
      .then(() => {
        if (disposed) return;
        const container = containerRef.current;
        const api = window.turnstile;
        if (!container || !api) return;
        widgetIdRef.current = api.render(container, {
          sitekey: siteKey,
          theme,
          language: "zh-CN",
          callback: (token: string) => onTokenRef.current(token),
          "error-callback": () => onTokenRef.current(null),
          "expired-callback": () => onTokenRef.current(null),
        });
      })
      .catch((error: unknown) => {
        if (disposed) return;
        setLoadError(error instanceof Error ? error.message : "验证码加载失败");
        onTokenRef.current(null);
      });

    return () => {
      disposed = true;
      const api = window.turnstile;
      if (api && widgetIdRef.current) {
        try {
          api.remove(widgetIdRef.current);
        } catch {
          // widget 已随 DOM 卸载
        }
      }
      widgetIdRef.current = null;
    };
  }, [siteKey, theme, resetKey]);

  return (
    <div className="web-turnstile">
      <div ref={containerRef} className="web-turnstile__widget" />
      {loadError ? (
        <p className="web-field__error" role="alert">
          {loadError}
        </p>
      ) : null}
    </div>
  );
}
