/**
 * 基础 UI 组件（无第三方依赖）。
 *
 * 所有组件只输出语义化结构与 `web-*` 类名，样式集中在 `web.css`。
 * 可访问性约定：表单控件必须由 `Field` 关联 `label`；错误提示 `role="alert"`。
 */

import {
  useEffect,
  type ButtonHTMLAttributes,
  type InputHTMLAttributes,
  type ReactNode,
  type SelectHTMLAttributes,
  type TextareaHTMLAttributes,
} from "react";
import { errorMessage } from "../lib/api";

// ---------------------------------------------------------------------------
// 按钮
// ---------------------------------------------------------------------------

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: "primary" | "ghost" | "danger" | "subtle";
  size?: "sm" | "md";
  loading?: boolean;
}

export function Button({
  variant = "ghost",
  size = "md",
  loading = false,
  className = "",
  children,
  disabled,
  type = "button",
  ...rest
}: ButtonProps): ReactNode {
  const classes = ["web-btn", `web-btn--${variant}`, `web-btn--${size}`, className]
    .filter(Boolean)
    .join(" ");
  return (
    <button type={type} className={classes} disabled={disabled || loading} aria-busy={loading} {...rest}>
      {loading ? <span className="web-spinner" aria-hidden="true" /> : null}
      <span>{children}</span>
    </button>
  );
}

// ---------------------------------------------------------------------------
// 容器
// ---------------------------------------------------------------------------

export function Card({
  title,
  subtitle,
  actions,
  children,
  className = "",
}: {
  title?: ReactNode;
  subtitle?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
}): ReactNode {
  return (
    <section className={`web-card ${className}`.trim()}>
      {title || actions ? (
        <header className="web-card__head">
          <div>
            {title ? <h2 className="web-card__title">{title}</h2> : null}
            {subtitle ? <p className="web-card__subtitle">{subtitle}</p> : null}
          </div>
          {actions ? <div className="web-card__actions">{actions}</div> : null}
        </header>
      ) : null}
      <div className="web-card__body">{children}</div>
    </section>
  );
}

export function Badge({
  tone = "muted",
  children,
}: {
  tone?: "ok" | "warn" | "danger" | "muted" | "info";
  children: ReactNode;
}): ReactNode {
  return <span className={`web-badge web-badge--${tone}`}>{children}</span>;
}

// ---------------------------------------------------------------------------
// 表单
// ---------------------------------------------------------------------------

export function Field({
  label,
  htmlFor,
  hint,
  error,
  required = false,
  children,
}: {
  label: string;
  htmlFor: string;
  hint?: string;
  error?: string | null;
  required?: boolean;
  children: ReactNode;
}): ReactNode {
  return (
    <div className="web-field">
      <label className="web-field__label" htmlFor={htmlFor}>
        {label}
        {required ? <span className="web-field__required">*</span> : null}
      </label>
      {children}
      {hint ? <p className="web-field__hint">{hint}</p> : null}
      {error ? (
        <p className="web-field__error" role="alert">
          {error}
        </p>
      ) : null}
    </div>
  );
}

export function TextInput({ className = "", ...rest }: InputHTMLAttributes<HTMLInputElement>): ReactNode {
  return <input className={`web-input ${className}`.trim()} {...rest} />;
}

export function TextArea({
  className = "",
  rows = 4,
  ...rest
}: TextareaHTMLAttributes<HTMLTextAreaElement>): ReactNode {
  return <textarea className={`web-textarea ${className}`.trim()} rows={rows} {...rest} />;
}

export function Select({
  className = "",
  children,
  ...rest
}: SelectHTMLAttributes<HTMLSelectElement>): ReactNode {
  return (
    <select className={`web-select ${className}`.trim()} {...rest}>
      {children}
    </select>
  );
}

export function Checkbox({
  label,
  ...rest
}: InputHTMLAttributes<HTMLInputElement> & { label: ReactNode }): ReactNode {
  return (
    <label className="web-check">
      <input type="checkbox" className="web-check__input" {...rest} />
      <span className="web-check__label">{label}</span>
    </label>
  );
}

// ---------------------------------------------------------------------------
// 状态三态
// ---------------------------------------------------------------------------

export function EmptyState({
  title,
  description,
  action,
}: {
  title: string;
  description?: string;
  action?: ReactNode;
}): ReactNode {
  return (
    <div className="web-empty">
      <p className="web-empty__title">{title}</p>
      {description ? <p className="web-empty__desc">{description}</p> : null}
      {action ? <div className="web-empty__action">{action}</div> : null}
    </div>
  );
}

export function ErrorState({
  error,
  onRetry,
  retryLabel = "重试",
}: {
  error: unknown;
  onRetry?: () => void;
  retryLabel?: string;
}): ReactNode {
  return (
    <div className="web-error" role="alert">
      <p className="web-error__title">加载失败</p>
      <p className="web-error__message">{errorMessage(error)}</p>
      {onRetry ? (
        <Button variant="primary" size="sm" onClick={onRetry}>
          {retryLabel}
        </Button>
      ) : null}
    </div>
  );
}

export function Skeleton({ lines = 3 }: { lines?: number }): ReactNode {
  return (
    <div className="web-skeleton-group" aria-hidden="true">
      {Array.from({ length: lines }).map((_, index) => (
        <div key={index} className="web-skeleton" />
      ))}
    </div>
  );
}

/** 加载态占位（带文案，供读屏识别）。 */
export function LoadingState({ label = "加载中…" }: { label?: string }): ReactNode {
  return (
    <div className="web-loading" role="status" aria-live="polite">
      <span className="web-spinner" aria-hidden="true" />
      <span>{label}</span>
    </div>
  );
}

// ---------------------------------------------------------------------------
// 表格
// ---------------------------------------------------------------------------

export interface Column<T> {
  key: string;
  header: ReactNode;
  render: (row: T) => ReactNode;
  /** 单元格宽度，例如 `120px`。 */
  width?: string;
  align?: "left" | "right" | "center";
}

export function DataTable<T>({
  columns,
  rows,
  rowKey,
  empty,
  caption,
}: {
  columns: Array<Column<T>>;
  rows: T[];
  rowKey: (row: T) => string | number;
  empty?: ReactNode;
  caption?: string;
}): ReactNode {
  if (rows.length === 0) {
    return <>{empty ?? <EmptyState title="暂无数据" />}</>;
  }
  return (
    <div className="web-table-wrap">
      <table className="web-table">
        {caption ? <caption className="web-table__caption">{caption}</caption> : null}
        <thead>
          <tr>
            {columns.map((column) => (
              <th
                key={column.key}
                scope="col"
                style={column.width ? { width: column.width } : undefined}
                className={column.align ? `web-align-${column.align}` : undefined}
              >
                {column.header}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr key={rowKey(row)}>
              {columns.map((column) => (
                <td key={column.key} className={column.align ? `web-align-${column.align}` : undefined}>
                  {column.render(row)}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

// ---------------------------------------------------------------------------
// 弹层
// ---------------------------------------------------------------------------

export function Modal({
  open,
  title,
  onClose,
  children,
  footer,
}: {
  open: boolean;
  title: string;
  onClose: () => void;
  children: ReactNode;
  footer?: ReactNode;
}): ReactNode {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;
  return (
    <div className="web-modal__overlay" onClick={onClose} role="presentation">
      <div
        className="web-modal"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        onClick={(event) => event.stopPropagation()}
      >
        <header className="web-modal__head">
          <h2 className="web-modal__title">{title}</h2>
          <button type="button" className="web-modal__close" onClick={onClose} aria-label="关闭">
            ×
          </button>
        </header>
        <div className="web-modal__body">{children}</div>
        {footer ? <footer className="web-modal__foot">{footer}</footer> : null}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// 分页
// ---------------------------------------------------------------------------

export function Pagination({
  page,
  limit,
  total,
  onChange,
}: {
  page: number;
  limit: number;
  total: number;
  onChange: (nextPage: number) => void;
}): ReactNode {
  const pageCount = limit > 0 ? Math.max(1, Math.ceil(total / limit)) : 1;
  return (
    <div className="web-pagination">
      <span className="web-pagination__info">
        共 {total} 条 · 第 {page} / {pageCount} 页
      </span>
      <div className="web-pagination__actions">
        <Button size="sm" onClick={() => onChange(page - 1)} disabled={page <= 1}>
          上一页
        </Button>
        <Button size="sm" onClick={() => onChange(page + 1)} disabled={page >= pageCount}>
          下一页
        </Button>
      </div>
    </div>
  );
}
