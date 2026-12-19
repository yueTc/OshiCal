export type AppearancePresetId =
  | "sakura"
  | "ocean"
  | "lavender"
  | "mint"
  | "amber"
  | "peach"
  | "graphite"
  | "custom";

export type AppearanceStyleId =
  | "soft"
  | "acrylic"
  | "mica"
  | "glass"
  | "paper"
  | "neon"
  | "focus";

export interface AppearancePalette {
  bg: string;
  surface: string;
  surfaceSoft: string;
  surfaceStrong: string;
  primary: string;
  primaryStrong: string;
  primarySoft: string;
  text: string;
  muted: string;
  faint: string;
  border: string;
  borderStrong: string;
}

export interface CustomAppearance {
  primary: string;
  background: string;
}

export interface AppearanceSettings {
  preset: AppearancePresetId;
  style: AppearanceStyleId;
  /** 0 接近实色，90 最通透；只影响支持透明合成的材质。 */
  transparency: number;
  custom: CustomAppearance;
  showScheduleSourceBadge: boolean;
  showScheduleRoomOwnerBadge: boolean;
}

export interface AppearancePreset {
  id: Exclude<AppearancePresetId, "custom">;
  name: string;
  description: string;
  palette: AppearancePalette;
}

export interface AppearanceStyle {
  id: AppearanceStyleId;
  name: string;
  description: string;
  native: boolean;
  translucent: boolean;
}

const STORAGE_KEY = "oshical.appearance";

const LIGHT_TEXT = "#241820";
const LIGHT_MUTED = "#75636d";
const LIGHT_FAINT = "#a3909a";
const DARK_TEXT = "#f8f4f7";
const DARK_MUTED = "#c9bdc4";
const DARK_FAINT = "#aa9ea6";

export const APPEARANCE_STYLES: AppearanceStyle[] = [
  {
    id: "soft",
    name: "柔光",
    description: "干净均衡，适合日常使用",
    native: false,
    translucent: false,
  },
  {
    id: "acrylic",
    name: "亚克力",
    description: "半透明磨砂与柔和透光",
    native: true,
    translucent: true,
  },
  {
    id: "mica",
    name: "云母",
    description: "细腻底色，贴近 Windows 11",
    native: true,
    translucent: true,
  },
  {
    id: "glass",
    name: "磨砂玻璃",
    description: "高透光与清晰层次",
    native: true,
    translucent: true,
  },
  {
    id: "paper",
    name: "纸感",
    description: "温暖哑光，降低视觉噪声",
    native: false,
    translucent: false,
  },
  {
    id: "neon",
    name: "霓虹",
    description: "高对比光晕与直播氛围",
    native: false,
    translucent: true,
  },
  {
    id: "focus",
    name: "极简",
    description: "去除装饰，优先信息密度",
    native: false,
    translucent: false,
  },
];

export const APPEARANCE_PRESETS: AppearancePreset[] = [
  {
    id: "sakura",
    name: "樱花粉",
    description: "柔和、轻盈",
    palette: {
      bg: "#fff8fb",
      surface: "#ffffff",
      surfaceSoft: "#fff2f7",
      surfaceStrong: "#fde9f1",
      primary: "#e94f88",
      primaryStrong: "#b83263",
      primarySoft: "#ffe3ee",
      text: LIGHT_TEXT,
      muted: LIGHT_MUTED,
      faint: LIGHT_FAINT,
      border: "#eedde5",
      borderStrong: "#e4c8d5",
    },
  },
  {
    id: "ocean",
    name: "海盐蓝",
    description: "清爽、专注",
    palette: {
      bg: "#f4f9ff",
      surface: "#ffffff",
      surfaceSoft: "#edf6ff",
      surfaceStrong: "#dceeff",
      primary: "#2f7fd3",
      primaryStrong: "#1d5d9e",
      primarySoft: "#e1f0ff",
      text: "#172435",
      muted: "#607184",
      faint: "#93a2b2",
      border: "#dbe9f6",
      borderStrong: "#c5dcf1",
    },
  },
  {
    id: "lavender",
    name: "薰衣草",
    description: "安静、雅致",
    palette: {
      bg: "#faf7ff",
      surface: "#ffffff",
      surfaceSoft: "#f5efff",
      surfaceStrong: "#e9dcff",
      primary: "#8b5cf6",
      primaryStrong: "#6840c7",
      primarySoft: "#eee5ff",
      text: "#251c35",
      muted: "#6f6382",
      faint: "#9d92ae",
      border: "#e8def6",
      borderStrong: "#d8c8ee",
    },
  },
  {
    id: "mint",
    name: "薄荷绿",
    description: "清新、自然",
    palette: {
      bg: "#f4fcf8",
      surface: "#ffffff",
      surfaceSoft: "#ebfaf3",
      surfaceStrong: "#d7f4e8",
      primary: "#1f9f79",
      primaryStrong: "#167357",
      primarySoft: "#ddf7ed",
      text: "#17261f",
      muted: "#5f746a",
      faint: "#91a59a",
      border: "#d9eee5",
      borderStrong: "#c3e3d6",
    },
  },
  {
    id: "amber",
    name: "暖杏橙",
    description: "温暖、明快",
    palette: {
      bg: "#fffaf1",
      surface: "#ffffff",
      surfaceSoft: "#fff5e5",
      surfaceStrong: "#ffebc9",
      primary: "#d97716",
      primaryStrong: "#a65308",
      primarySoft: "#ffedd3",
      text: "#2b2117",
      muted: "#78685b",
      faint: "#aa9a8c",
      border: "#f1e1cf",
      borderStrong: "#e8cfb3",
    },
  },
  {
    id: "peach",
    name: "蜜桃红",
    description: "活泼、鲜明",
    palette: {
      bg: "#fff7f7",
      surface: "#ffffff",
      surfaceSoft: "#fff0f1",
      surfaceStrong: "#ffe0e3",
      primary: "#d94a64",
      primaryStrong: "#a62d44",
      primarySoft: "#ffe4e8",
      text: "#2b1b20",
      muted: "#78636a",
      faint: "#aa929a",
      border: "#f0dde1",
      borderStrong: "#e6c7ce",
    },
  },
  {
    id: "graphite",
    name: "石墨灰",
    description: "克制、专业",
    palette: {
      bg: "#f7f8fa",
      surface: "#ffffff",
      surfaceSoft: "#f0f2f5",
      surfaceStrong: "#e4e8ee",
      primary: "#536579",
      primaryStrong: "#36485c",
      primarySoft: "#e8edf2",
      text: "#1f252c",
      muted: "#68727e",
      faint: "#9aa3ad",
      border: "#dde2e8",
      borderStrong: "#cbd3dc",
    },
  },
];

export const MAX_MATERIAL_TRANSPARENCY = 90;

const MATERIAL_STYLE_WEIGHTS: Record<AppearanceStyleId, {
  card: number;
  sidebar: number;
  control: number;
  page: number;
  chrome: number;
}> = {
  soft: { card: 1, sidebar: 1, control: 1, page: 1, chrome: 1 },
  acrylic: { card: 0.76, sidebar: 0.68, control: 0.64, page: 0.78, chrome: 0.72 },
  mica: { card: 0.9, sidebar: 0.86, control: 0.84, page: 0.93, chrome: 0.89 },
  glass: { card: 0.58, sidebar: 0.52, control: 0.48, page: 0.62, chrome: 0.54 },
  paper: { card: 0.98, sidebar: 0.98, control: 0.94, page: 1, chrome: 1 },
  neon: { card: 0.82, sidebar: 0.74, control: 0.68, page: 0.9, chrome: 0.8 },
  focus: { card: 1, sidebar: 1, control: 1, page: 1, chrome: 1 },
};

export const DEFAULT_APPEARANCE: AppearanceSettings = {
  preset: "sakura",
  style: "soft",
  transparency: 30,
  showScheduleSourceBadge: true,
  showScheduleRoomOwnerBadge: true,
  custom: {
    primary: "#e94f88",
    background: "#fff8fb",
  },
};

const PRESET_IDS = new Set<AppearancePresetId>([
  ...APPEARANCE_PRESETS.map((preset) => preset.id),
  "custom",
]);

const STYLE_IDS = new Set<AppearanceStyleId>(
  APPEARANCE_STYLES.map((style) => style.id),
);

function normalizeTransparency(value: unknown): number {
  const numeric = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(numeric)) {
    return DEFAULT_APPEARANCE.transparency;
  }
  return Math.round(Math.min(MAX_MATERIAL_TRANSPARENCY, Math.max(0, numeric)));
}

function normalizeHex(value: string, fallback: string): string {
  const match = /^#?([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(value.trim());
  if (!match) {
    return fallback;
  }
  const raw = match[1].length === 3
    ? match[1].split("").map((part) => part + part).join("")
    : match[1];
  return `#${raw.toLowerCase()}`;
}

function parseHex(value: string): [number, number, number] {
  const normalized = normalizeHex(value, "#000000").slice(1);
  return [
    Number.parseInt(normalized.slice(0, 2), 16),
    Number.parseInt(normalized.slice(2, 4), 16),
    Number.parseInt(normalized.slice(4, 6), 16),
  ];
}

function channelToHex(value: number): string {
  return Math.round(Math.min(255, Math.max(0, value))).toString(16).padStart(2, "0");
}

function mix(left: string, right: string, rightWeight: number): string {
  const leftRgb = parseHex(left);
  const rightRgb = parseHex(right);
  const weight = Math.min(1, Math.max(0, rightWeight));
  return `#${leftRgb.map((channel, index) => channelToHex(channel * (1 - weight) + rightRgb[index] * weight)).join("")}`;
}

function rgbChannels(value: string): string {
  return parseHex(value).join(", ");
}

function relativeLuminance(value: string): number {
  const channels = parseHex(value).map((channel) => {
    const normalized = channel / 255;
    return normalized <= 0.03928
      ? normalized / 12.92
      : ((normalized + 0.055) / 1.055) ** 2.4;
  });
  return channels[0] * 0.2126 + channels[1] * 0.7152 + channels[2] * 0.0722;
}

export function colorContrastRatio(left: string, right: string): number {
  const leftLuminance = relativeLuminance(left);
  const rightLuminance = relativeLuminance(right);
  const lighter = Math.max(leftLuminance, rightLuminance);
  const darker = Math.min(leftLuminance, rightLuminance);
  return (lighter + 0.05) / (darker + 0.05);
}

function ensureContrast(foreground: string, background: string, minimum: number): string {
  const normalized = normalizeHex(foreground, "#000000");
  if (colorContrastRatio(normalized, background) >= minimum) {
    return normalized;
  }
  const blackContrast = colorContrastRatio("#000000", background);
  const whiteContrast = colorContrastRatio("#ffffff", background);
  const target = blackContrast >= whiteContrast ? "#000000" : "#ffffff";
  for (let step = 1; step <= 20; step += 1) {
    const candidate = mix(normalized, target, step / 20);
    if (colorContrastRatio(candidate, background) >= minimum) {
      return candidate;
    }
  }
  return target;
}

function bestForeground(backgrounds: string[]): "#000000" | "#ffffff" {
  const blackScore = Math.min(...backgrounds.map((background) => colorContrastRatio("#000000", background)));
  const whiteScore = Math.min(...backgrounds.map((background) => colorContrastRatio("#ffffff", background)));
  return blackScore >= whiteScore ? "#000000" : "#ffffff";
}

/** Ink used inside the brand mark plate; must match the shipped app icon. */
const BRAND_MARK_INK = "#fff8fb";

/**
 * The brand mark never uses `--on-primary`: that token flips between black and
 * white at a luminance threshold, which made the logo artwork switch colour
 * whenever the palette changed. Instead the plate is darkened until the fixed
 * light ink stays readable (3:1, the threshold for non-text graphics).
 */
function brandMarkPlate(color: string, minimum = 3): string {
  const normalized = normalizeHex(color, "#241820");
  if (colorContrastRatio(BRAND_MARK_INK, normalized) >= minimum) {
    return normalized;
  }
  for (let step = 1; step <= 20; step += 1) {
    const candidate = mix(normalized, "#000000", step / 20);
    if (colorContrastRatio(BRAND_MARK_INK, candidate) >= minimum) {
      return candidate;
    }
  }
  return "#241820";
}

function customPalette(custom: CustomAppearance): AppearancePalette {
  const rawPrimary = normalizeHex(custom.primary, DEFAULT_APPEARANCE.custom.primary);
  const background = normalizeHex(custom.background, DEFAULT_APPEARANCE.custom.background);
  const dark = relativeLuminance(background) < 0.2;
  const primary = ensureContrast(rawPrimary, background, 4.5);
  const surface = dark
    ? mix(background, "#000000", 0.08)
    : mix(background, "#ffffff", 0.92);
  const textBase = dark ? DARK_TEXT : LIGHT_TEXT;
  const text = ensureContrast(textBase, surface, 7);
  return {
    bg: background,
    surface,
    surfaceSoft: dark
      ? mix(background, primary, 0.12)
      : mix(primary, "#ffffff", 0.9),
    surfaceStrong: dark
      ? mix(background, primary, 0.22)
      : mix(primary, "#ffffff", 0.78),
    primary,
    primaryStrong: ensureContrast(
      mix(primary, dark ? "#ffffff" : "#000000", 0.32),
      surface,
      4.5,
    ),
    primarySoft: dark
      ? mix(background, primary, 0.16)
      : mix(primary, "#ffffff", 0.84),
    text,
    muted: ensureContrast(dark ? DARK_MUTED : LIGHT_MUTED, surface, 4.5),
    faint: ensureContrast(dark ? DARK_FAINT : LIGHT_FAINT, surface, 3),
    border: mix(background, text, dark ? 0.2 : 0.18),
    borderStrong: mix(background, text, dark ? 0.32 : 0.3),
  };
}

export interface AppearanceContrastReport {
  backgroundIsDark: boolean;
  rawPrimaryContrast: number;
  effectivePrimaryContrast: number;
  textContrast: number;
  primaryAutoAdjusted: boolean;
  primaryForeground: "#000000" | "#ffffff";
}

export function normalizeAppearanceSettings(
  value: Partial<AppearanceSettings> | null | undefined,
): AppearanceSettings {
  const presetValue = value?.preset;
  const preset = typeof presetValue === "string" && PRESET_IDS.has(presetValue as AppearancePresetId)
    ? presetValue as AppearancePresetId
    : DEFAULT_APPEARANCE.preset;
  const styleValue = value?.style;
  const style = typeof styleValue === "string" && STYLE_IDS.has(styleValue as AppearanceStyleId)
    ? styleValue as AppearanceStyleId
    : DEFAULT_APPEARANCE.style;
  return {
    preset,
    style,
    transparency: normalizeTransparency(value?.transparency),
    showScheduleSourceBadge: typeof value?.showScheduleSourceBadge === "boolean"
      ? value.showScheduleSourceBadge
      : DEFAULT_APPEARANCE.showScheduleSourceBadge,
    showScheduleRoomOwnerBadge: typeof value?.showScheduleRoomOwnerBadge === "boolean"
      ? value.showScheduleRoomOwnerBadge
      : DEFAULT_APPEARANCE.showScheduleRoomOwnerBadge,
    custom: {
      primary: normalizeHex(value?.custom?.primary ?? "", DEFAULT_APPEARANCE.custom.primary),
      background: normalizeHex(value?.custom?.background ?? "", DEFAULT_APPEARANCE.custom.background),
    },
  };
}

export function inspectAppearanceContrast(settings: AppearanceSettings): AppearanceContrastReport {
  const normalized = normalizeAppearanceSettings(settings);
  const palette = resolveAppearancePalette(normalized);
  const rawPrimary = normalized.preset === "custom"
    ? normalized.custom.primary
    : palette.primary;
  return {
    backgroundIsDark: relativeLuminance(palette.bg) < 0.2,
    rawPrimaryContrast: colorContrastRatio(rawPrimary, palette.bg),
    effectivePrimaryContrast: colorContrastRatio(palette.primary, palette.bg),
    textContrast: colorContrastRatio(palette.text, palette.surface),
    primaryAutoAdjusted: rawPrimary !== palette.primary,
    primaryForeground: bestForeground([palette.primary, palette.primaryStrong]),
  };
}

export function resolveAppearancePalette(settings: AppearanceSettings): AppearancePalette {
  const normalized = normalizeAppearanceSettings(settings);
  if (normalized.preset === "custom") {
    return customPalette(normalized.custom);
  }
  return APPEARANCE_PRESETS.find((preset) => preset.id === normalized.preset)?.palette
    ?? APPEARANCE_PRESETS[0].palette;
}

export function readAppearanceSettings(): AppearanceSettings {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) {
      return normalizeAppearanceSettings(DEFAULT_APPEARANCE);
    }
    const parsed = JSON.parse(raw) as Partial<AppearanceSettings>;
    return normalizeAppearanceSettings(parsed);
  } catch {
    return normalizeAppearanceSettings(DEFAULT_APPEARANCE);
  }
}

export function saveAppearanceSettings(settings: AppearanceSettings): void {
  try {
    const normalized = normalizeAppearanceSettings(settings);
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(normalized));
  } catch {
    // The active palette still works for this session when storage is unavailable.
  }
}

export function applyAppearance(settings: AppearanceSettings, { nativeMaterial = true } = {}): void {
  if (typeof document === "undefined") {
    return;
  }
  const normalized = normalizeAppearanceSettings(settings);
  const palette = resolveAppearancePalette(normalized);
  const root = document.documentElement;
  const previousStyle = root.dataset.appearanceStyle;
  const appearanceStyleChanged = previousStyle !== undefined && previousStyle !== normalized.style;
  const mainContent = appearanceStyleChanged
    ? document.querySelector<HTMLElement>(".main-content")
    : null;
  const preservedScrollTop = mainContent?.scrollTop ?? 0;
  const primaryRgb = rgbChannels(palette.primary);
  const shadowRgb = rgbChannels(mix(palette.primary, "#241820", 0.36));
  const contrast = inspectAppearanceContrast(normalized);
  const materialWeights = MATERIAL_STYLE_WEIGHTS[normalized.style];
  const materialStrength = 1 - normalized.transparency / 100;
  const materialPercent = (weight: number) => `${Math.round(weight * materialStrength * 100)}%`;
  const brandMarkFrom = brandMarkPlate(mix(palette.primary, "#000000", 0.1));
  const brandMarkTo = brandMarkPlate(mix(palette.primaryStrong, "#000000", 0.06));
  const values: Record<string, string> = {
    "--bg": palette.bg,
    "--surface": palette.surface,
    "--surface-soft": palette.surfaceSoft,
    "--surface-strong": palette.surfaceStrong,
    "--primary": palette.primary,
    "--primary-strong": palette.primaryStrong,
    "--primary-soft": palette.primarySoft,
    "--on-primary": contrast.primaryForeground,
    "--brand-mark-ink": BRAND_MARK_INK,
    "--brand-mark-from": brandMarkFrom,
    "--brand-mark-to": brandMarkTo,
    "--brand-mark-plate": brandMarkFrom,
    "--text": palette.text,
    "--muted": palette.muted,
    "--faint": palette.faint,
    "--border": palette.border,
    "--border-strong": palette.borderStrong,
    "--primary-rgb": primaryRgb,
    "--shadow-rgb": shadowRgb,
    "--shadow": `0 16px 50px rgba(${shadowRgb}, 0.12)`,
    "--shadow-soft": `0 8px 24px rgba(${shadowRgb}, 0.08)`,
    "--material-transparency": `${normalized.transparency}%`,
    "--material-card-opacity": materialPercent(materialWeights.card),
    "--material-sidebar-opacity": materialPercent(materialWeights.sidebar),
    "--material-control-opacity": materialPercent(materialWeights.control),
    "--material-page-opacity": materialPercent(materialWeights.page),
    "--material-chrome-opacity": materialPercent(materialWeights.chrome),
  };
  for (const [name, value] of Object.entries(values)) {
    root.style.setProperty(name, value);
  }
  root.dataset.appearance = normalized.preset;
  root.dataset.appearanceStyle = normalized.style;
  root.dataset.appearancePlatform = detectAppearancePlatform();
  root.dataset.appearanceShell = "__TAURI_INTERNALS__" in window ? "tauri" : "web";
  root.dataset.appearanceTone = contrast.backgroundIsDark ? "dark" : "light";
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", palette.bg);
  if (nativeMaterial) applyNativeWindowMaterial(normalized.style, root);
  if (mainContent) {
    window.requestAnimationFrame(() => {
      if (mainContent.isConnected) {
        mainContent.scrollTop = preservedScrollTop;
      }
    });
  }
}

let lastNativeMaterialStyle: AppearanceStyleId | null = null;
let nativeMaterialRequest = 0;
let windowsAcrylicState: "idle" | "pending" | "ready" | "unavailable" = "idle";

function detectAppearancePlatform(): "windows" | "macos" | "linux" {
  if (typeof navigator === "undefined") {
    return "linux";
  }
  if (/Windows/i.test(navigator.userAgent)) {
    return "windows";
  }
  if (/Macintosh|Mac OS X/i.test(navigator.userAgent)) {
    return "macos";
  }
  return "linux";
}

function applyNativeWindowMaterial(style: AppearanceStyleId, root: HTMLElement): void {
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
    return;
  }
  const platform = detectAppearancePlatform();
  if (platform === "linux") {
    return;
  }

  // Windows 只初始化一次稳定的 Acrylic 合成层。切换材质或拖动透明度时不再调用
  // setEffects/clearEffects，避免 DWM 重建导致设置页卡住或窗口闪烁。
  if (platform === "windows") {
    if (windowsAcrylicState !== "idle") {
      return;
    }
    windowsAcrylicState = "pending";
    const request = ++nativeMaterialRequest;
    void import("@tauri-apps/api/window")
      .then(async ({ Effect, getCurrentWindow }) => {
        if (request !== nativeMaterialRequest) {
          return;
        }
        await getCurrentWindow().setEffects({ effects: [Effect.Acrylic] });
        windowsAcrylicState = "ready";
        root.dataset.appearanceNativeMaterial = "acrylic";
      })
      .catch(() => {
        // Windows 10 或旧驱动不支持时走纯 CSS 降级，并避免后续反复重试。
        if (request === nativeMaterialRequest) {
          windowsAcrylicState = "unavailable";
          delete root.dataset.appearanceNativeMaterial;
        }
      });
    return;
  }

  if (lastNativeMaterialStyle === style) {
    return;
  }
  lastNativeMaterialStyle = style;
  const request = ++nativeMaterialRequest;
  void import("@tauri-apps/api/window")
    .then(async ({ Effect, EffectState, getCurrentWindow }) => {
      if (request !== nativeMaterialRequest) {
        return;
      }
      const currentWindow = getCurrentWindow();
      const effect = style === "mica"
        ? Effect.Mica
        : style === "glass"
          ? Effect.Blur
          : style === "acrylic"
            ? Effect.Acrylic
            : null;
      if (!effect) {
        await currentWindow.clearEffects();
        return;
      }
      await currentWindow.setEffects({
        effects: [effect, Effect.UnderWindowBackground],
        state: EffectState.FollowsWindowActiveState,
      });
    })
    .catch(() => {
      if (request === nativeMaterialRequest && lastNativeMaterialStyle === style) {
        lastNativeMaterialStyle = null;
      }
    });
}
