/**
 * 外观主题：深浅模式 + 主色。
 *
 * 设计取舍：
 * - 主题只影响本机渲染，存 `localStorage`，不与服务端同步（避免为一个纯展示偏好加接口与审计）；
 * - 深浅三态（跟随系统 / 浅色 / 深色）由 JS 解析成 `data-theme="light|dark"` 写到 `<html>`，
 *   CSS 只认属性，不再依赖 `prefers-color-scheme`（`web.css` 里保留了无属性时的媒体查询兜底，防止首屏闪白）；
 * - 主色用 `data-accent` 选预设令牌；「自定义」走内联 `--custom-accent`，由 CSS 用 `color-mix()` 派生深浅两侧；
 * - 首帧读取在模块加载时完成（`readStoredTheme()`），因此 Provider 首次渲染前 `<html>` 已是正确主题。
 */

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";

export type ThemeMode = "system" | "light" | "dark";
export type AccentKey = "sakura" | "ocean" | "violet" | "forest" | "amber" | "custom";

export interface ThemeState {
  mode: ThemeMode;
  accent: AccentKey;
  /** 仅 `accent === "custom"` 时有意义：#rrggbb。 */
  customAccent: string;
}

export interface AccentPreset {
  key: Exclude<AccentKey, "custom">;
  label: string;
  /** 色块展示用的主色（与 CSS 令牌保持同步）。 */
  swatch: string;
}

export const ACCENT_PRESETS: AccentPreset[] = [
  { key: "sakura", label: "樱花粉", swatch: "#e94f88" },
  { key: "ocean", label: "海盐蓝", swatch: "#2f7de1" },
  { key: "violet", label: "紫藤", swatch: "#8b5cf6" },
  { key: "forest", label: "森野绿", swatch: "#12a06a" },
  { key: "amber", label: "暖橙", swatch: "#e0801f" },
];

export const THEME_MODES: Array<{ key: ThemeMode; label: string }> = [
  { key: "system", label: "跟随系统" },
  { key: "light", label: "浅色" },
  { key: "dark", label: "深色" },
];

const STORAGE_KEY = "oshical.web.theme";
const DEFAULT_CUSTOM_ACCENT = "#e94f88";
const DEFAULT_THEME: ThemeState = { mode: "system", accent: "sakura", customAccent: DEFAULT_CUSTOM_ACCENT };

const MODE_VALUES: readonly ThemeMode[] = ["system", "light", "dark"];
const ACCENT_VALUES: readonly AccentKey[] = ["sakura", "ocean", "violet", "forest", "amber", "custom"];

function isHexColor(value: string): boolean {
  return /^#[0-9a-f]{6}$/i.test(value);
}

/** 读取本地偏好；任何异常都退回默认值，不让坏数据卡住首屏。 */
export function readStoredTheme(): ThemeState {
  if (typeof window === "undefined") return DEFAULT_THEME;
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return DEFAULT_THEME;
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") return DEFAULT_THEME;
    const record = parsed as Partial<ThemeState>;
    const mode = MODE_VALUES.includes(record.mode as ThemeMode) ? (record.mode as ThemeMode) : "system";
    const accent = ACCENT_VALUES.includes(record.accent as AccentKey)
      ? (record.accent as AccentKey)
      : "sakura";
    const customAccent =
      typeof record.customAccent === "string" && isHexColor(record.customAccent)
        ? record.customAccent
        : DEFAULT_CUSTOM_ACCENT;
    return { mode, accent, customAccent };
  } catch {
    return DEFAULT_THEME;
  }
}

/** `system` 解析成当前实际明暗。 */
export function resolveMode(mode: ThemeMode): "light" | "dark" {
  if (mode !== "system") return mode;
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return "light";
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

/** 把主题写到 `<html>`：属性 + 自定义主色内联变量。 */
export function applyTheme(state: ThemeState): void {
  if (typeof document === "undefined") return;
  const root = document.documentElement;
  root.dataset.theme = resolveMode(state.mode);
  root.dataset.accent = state.accent;
  if (state.accent === "custom") {
    root.style.setProperty("--custom-accent", state.customAccent);
  } else {
    root.style.removeProperty("--custom-accent");
  }
}

function persistTheme(state: ThemeState): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(state));
  } catch {
    // 隐私模式/配额不足：忽略，主题在本次会话内仍然生效
  }
}

interface ThemeContextValue {
  theme: ThemeState;
  /** 解析后的实际明暗，供绘制选取。 */
  resolved: "light" | "dark";
  setMode: (mode: ThemeMode) => void;
  setAccent: (accent: AccentKey) => void;
  setCustomAccent: (color: string) => void;
}

const ThemeContext = createContext<ThemeContextValue | null>(null);

export function ThemeProvider({ children }: { children: ReactNode }): ReactNode {
  const [theme, setTheme] = useState<ThemeState>(() => {
    const initial = readStoredTheme();
    applyTheme(initial);
    return initial;
  });
  const [resolved, setResolved] = useState<"light" | "dark">(() => resolveMode(theme.mode));

  useEffect(() => {
    applyTheme(theme);
    setResolved(resolveMode(theme.mode));
    persistTheme(theme);
  }, [theme]);

  // 跟随系统：只在 mode === "system" 时订阅，切到显式模式后立刻解绑
  useEffect(() => {
    if (theme.mode !== "system") return;
    if (typeof window.matchMedia !== "function") return;
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = () => {
      applyTheme(theme);
      setResolved(resolveMode("system"));
    };
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, [theme]);

  const setMode = useCallback((mode: ThemeMode) => {
    setTheme((current) => ({ ...current, mode }));
  }, []);

  const setAccent = useCallback((accent: AccentKey) => {
    setTheme((current) => ({ ...current, accent }));
  }, []);

  const setCustomAccent = useCallback((color: string) => {
    if (!isHexColor(color)) return;
    setTheme((current) => ({ ...current, accent: "custom", customAccent: color }));
  }, []);

  const value = useMemo<ThemeContextValue>(
    () => ({ theme, resolved, setMode, setAccent, setCustomAccent }),
    [theme, resolved, setMode, setAccent, setCustomAccent],
  );

  return <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>;
}

export function useTheme(): ThemeContextValue {
  const value = useContext(ThemeContext);
  if (!value) throw new Error("useTheme 必须在 ThemeProvider 内使用");
  return value;
}
