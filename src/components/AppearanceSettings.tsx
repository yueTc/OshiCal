import { AlertTriangle, Check, Palette, RotateCcw } from "lucide-react";
import type { CSSProperties } from "react";
import {
  APPEARANCE_PRESETS,
  APPEARANCE_STYLES,
  DEFAULT_APPEARANCE,
  inspectAppearanceContrast,
  resolveAppearancePalette,
  type AppearanceSettings,
  type AppearanceStyleId,
} from "../lib/appearance";

interface AppearanceSettingsPanelProps {
  value: AppearanceSettings;
  onChange: (value: AppearanceSettings) => void;
}

export default function AppearanceSettingsPanel({ value, onChange }: AppearanceSettingsPanelProps) {
  const palette = resolveAppearancePalette(value);
  const contrast = inspectAppearanceContrast(value);

  function selectPreset(preset: AppearanceSettings["preset"]) {
    onChange({ ...value, preset });
  }

  function selectStyle(style: AppearanceStyleId) {
    onChange({ ...value, style });
  }

  function updateCustom(key: "primary" | "background", color: string) {
    onChange({
      ...value,
      preset: "custom",
      custom: { ...value.custom, [key]: color },
    });
  }

  return (
    <section className="settings-card span-2 appearance-card">
      <header>
        <h2>外观与配色</h2>
        <span className="setting-scope local">仅当前设备</span>
      </header>

      <div className="appearance-subhead">
        <div>
          <strong>材质风格</strong>
          <span>Windows 上三档共用系统亚克力模糊。磨砂玻璃透光最多，亚克力居中，云母底色最浓。效果取决于系统透明效果设置。</span>
        </div>
        <span className="appearance-native-note">自动适配系统材质</span>
      </div>

      <div className="appearance-material-grid" role="group" aria-label="界面材质风格">
        {APPEARANCE_STYLES.map((style) => {
          const active = value.style === style.id;
          return (
            <button
              type="button"
              aria-pressed={active}
              key={style.id}
              className={`appearance-material ${active ? "active" : ""}`}
              onClick={() => selectStyle(style.id)}
            >
              <span className={`appearance-material-preview ${style.id}`} aria-hidden="true">
                <i />
                <i />
                <i />
              </span>
              <span className="appearance-material-copy">
                <span>
                  <strong>{style.name}</strong>
                  {style.native ? <em>系统</em> : null}
                </span>
                <small>{style.description}</small>
              </span>
              {active ? <Check className="appearance-selected" size={15} /> : null}
            </button>
          );
        })}
      </div>

      <div className="appearance-subhead appearance-color-heading">
        <div>
          <strong>配色方案</strong>
          <span>配色与材质独立组合；同一材质可以搭配不同主色和背景色。</span>
        </div>
      </div>

      <div className="appearance-presets" aria-label="常用配色">
        {APPEARANCE_PRESETS.map((preset) => {
          const active = value.preset === preset.id;
          const style = {
            "--preview-bg": preset.palette.bg,
            "--preview-soft": preset.palette.surfaceStrong,
            "--preview-primary": preset.palette.primary,
            "--preview-strong": preset.palette.primaryStrong,
          } as CSSProperties;
          return (
            <button
              type="button"
              key={preset.id}
              className={`appearance-preset ${active ? "active" : ""}`}
              onClick={() => selectPreset(preset.id)}
              aria-pressed={active}
            >
              <span className="appearance-swatch" style={style}>
                <i />
              </span>
              <span className="appearance-preset-copy">
                <strong>{preset.name}</strong>
                <small>{preset.description}</small>
              </span>
              {active ? <Check className="appearance-selected" size={15} /> : null}
            </button>
          );
        })}

        <button
          type="button"
          className={`appearance-preset custom-entry ${value.preset === "custom" ? "active" : ""}`}
          onClick={() => selectPreset("custom")}
          aria-pressed={value.preset === "custom"}
          style={{ "--preview-primary": palette.primary } as CSSProperties}
        >
          <span className="appearance-swatch custom-entry-swatch"><i /><i /><i /></span>
          <span className="appearance-preset-copy">
            <strong>自定义配色</strong>
            <small>自由选择颜色</small>
          </span>
          {value.preset === "custom" ? <Check className="appearance-selected" size={15} /> : null}
        </button>
      </div>

      <div className={`appearance-custom ${value.preset === "custom" ? "active" : ""}`}>
        <div className="appearance-custom-head">
          <Palette size={17} />
          <div>
            <strong>自定义配色</strong>
          </div>
        </div>
        <div className="appearance-color-grid">
          <label className="appearance-color-field">
            <span>主色</span>
            <span className="appearance-color-input">
              <input
                type="color"
                value={value.custom.primary}
                onChange={(event) => updateCustom("primary", event.target.value)}
                aria-label="自定义主色"
              />
              <code>{value.custom.primary.toUpperCase()}</code>
            </span>
          </label>
          <label className="appearance-color-field">
            <span>背景色</span>
            <span className="appearance-color-input">
              <input
                type="color"
                value={value.custom.background}
                onChange={(event) => updateCustom("background", event.target.value)}
                aria-label="自定义背景色"
              />
              <code>{value.custom.background.toUpperCase()}</code>
            </span>
          </label>
          <button
            type="button"
            className="button secondary appearance-reset"
            onClick={() => onChange({
              ...value,
              preset: DEFAULT_APPEARANCE.preset,
              custom: { ...DEFAULT_APPEARANCE.custom },
            })}
          >
            <RotateCcw size={15} />
            恢复默认
          </button>
        </div>
        {value.preset === "custom" && contrast.primaryAutoAdjusted ? (
          <div className="appearance-contrast-warning" role="status">
            <AlertTriangle size={16} />
            <span>
              主色与背景对比度仅 {contrast.rawPrimaryContrast.toFixed(1)}:1，已自动调整强调色到
              {" "}{contrast.effectivePrimaryContrast.toFixed(1)}:1，确保按钮和文字可读。
            </span>
          </div>
        ) : null}
      </div>
    </section>
  );
}