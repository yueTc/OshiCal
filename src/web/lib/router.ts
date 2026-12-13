/**
 * 手写 hash 路由（不引入 react-router）。
 *
 * 地址形状：`#/catalog`、`#/admin/users`、`#/feedback?ticket=12`。
 * 只做「读取 + 跳转 + 订阅变化」三件事，路由表与守卫由 `App.tsx` 决定。
 */

import { useEffect, useState } from "react";

export interface Route {
  /** 规范化后的路径，恒以 `/` 开头且无尾部 `/`，例如 `/admin/users`。 */
  path: string;
  /** 路径分段，例如 `["admin","users"]`。 */
  segments: string[];
  /** 查询参数（来自 hash 中 `?` 之后的部分）。 */
  query: URLSearchParams;
  /** 原始 hash（不含 `#`）。 */
  raw: string;
}

function normalizePath(path: string): string {
  const trimmed = path.trim();
  if (!trimmed) return "/";
  const withLeading = trimmed.startsWith("/") ? trimmed : `/${trimmed}`;
  const collapsed = withLeading.replace(/\/{2,}/g, "/");
  if (collapsed.length > 1 && collapsed.endsWith("/")) return collapsed.slice(0, -1);
  return collapsed;
}

function currentHash(): string {
  return window.location.hash.replace(/^#/, "");
}

/** 读取当前路由（不订阅变化）。 */
export function readRoute(): Route {
  const raw = currentHash();
  const index = raw.indexOf("?");
  const pathPart = index === -1 ? raw : raw.slice(0, index);
  const queryPart = index === -1 ? "" : raw.slice(index + 1);
  const path = normalizePath(pathPart);
  return {
    path,
    segments: path.split("/").filter(Boolean),
    query: new URLSearchParams(queryPart),
    raw,
  };
}

/** 订阅 hash 变化的路由 hook。 */
export function useRoute(): Route {
  const [route, setRoute] = useState<Route>(() => readRoute());
  useEffect(() => {
    const onChange = () => setRoute(readRoute());
    window.addEventListener("hashchange", onChange);
    return () => window.removeEventListener("hashchange", onChange);
  }, []);
  return route;
}

export type QueryValue = string | number | boolean | null | undefined;

/** 拼查询串；空值跳过。 */
export function buildQuery(params: Record<string, QueryValue>): string {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value === null || value === undefined || value === "") continue;
    search.set(key, String(value));
  }
  const text = search.toString();
  return text ? `?${text}` : "";
}

/**
 * 跳转。`replace` 用 `history.replaceState` 并手动广播 `hashchange`，
 * 因为 `replaceState` 本身不触发该事件。
 */
export function navigate(path: string, options: { replace?: boolean } = {}): void {
  const target = `#${normalizePath(path)}`;
  if (window.location.hash === target) return;
  if (options.replace) {
    window.history.replaceState(null, "", target);
    window.dispatchEvent(new HashChangeEvent("hashchange"));
    return;
  }
  window.location.hash = target;
}

/** 把查询参数写进当前路径并跳转。 */
export function navigateWithQuery(path: string, params: Record<string, QueryValue>): void {
  navigate(`${normalizePath(path)}${buildQuery(params)}`);
}

/** 某路径是否命中（前缀匹配，用于侧边栏高亮）。 */
export function isActive(path: string, target: string): boolean {
  if (target === "/") return path === "/";
  return path === target || path.startsWith(`${target}/`);
}
