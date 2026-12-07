import { AlertTriangle, Check, Palette, RotateCcw } from "lucide-react";
import type { CSSProperties } from "react";
import {
  APPEARANCE_PRESETS,
  APPEARANCE_STYLES,
  DEFAULT_APPEARANCE,
  MAX_MATERIAL_TRANSPARENCY,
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
  const activeStyle = APPEARANCE_STYLES.find((style) => style.id === value.style);
  const supportsTransparency = activeStyle?.translucent ?? false;

  function selectPreset(preset: AppearanceSettings["preset"]) {
    onChange({ ...value, preset });
  }

  function selectStyle(style: AppearanceStyleId) {
    onChange({ ...value, style });
  }

  function updateTransparency(transparency: number) {
    onChange({ ...value, transparency });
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
        <span>先选择材质风格，再搭配常用配色或自定义颜色；修改后立即生效。</span>
      </header>

      <div className="appearance-subhead">
        <div>
          <strong>材质风格</strong>
          <span>亚克力、云母和磨砂玻璃会优先使用系统材质，不支持时自动切换为等效视觉效果。</span>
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

      {supportsTransparency ? (
        <div className="appearance-transparency">
          <div className="appearance-transparency-head">
            <div>
              <strong>材质透明度</strong>
              <span>调低更实、更易读；调高能透出更多桌面背景，建议保持在 20%–60%。</span>
            </div>
            <output htmlFor="appearance-transparency">{value.transparency}%</output>
          </div>
          <input
            id="appearance-transparency"
            type="range"
            min={0}
            max={MAX_MATERIAL_TRANSPARENCY}
            step={1}
            value={value.transparency}
            onChange={(event) => updateTransparency(Number(event.target.value))}
            style={{ "--transparency-progress": `${(value.transparency / MAX_MATERIAL_TRANSPARENCY) * 100}%` } as CSSProperties}
            aria-label="材质透明度"
          />
          <div className="appearance-transparency-scale" aria-hidden="true">
            <span>实色</span>
            <span>通透</span>
          </div>
        </div>
      ) : null}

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
            <span>主色用于按钮、导航和强调元素；背景色用于页面底色与光晕。</span>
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
              transparency: DEFAULT_APPEARANCE.transparency,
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