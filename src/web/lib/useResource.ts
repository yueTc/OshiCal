/**
 * 通用资源加载 hook：把「加载 / 错误 / 数据」三态固化下来。
 *
 * 页面不写裸 `useEffect + fetch`，统一用它，保证三态齐全、卸载后不 setState。
 * `loader` 不接受 AbortSignal，因此用 cancelled 标志丢弃过期结果。
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { isApiError } from "./api";

export interface Resource<T> {
  data: T | null;
  error: unknown;
  loading: boolean;
  /** 重新加载（保留旧数据，避免闪烁）。 */
  reload: () => void;
  /** 本地写入（乐观更新 / 局部刷新）。 */
  setData: (next: T | ((prev: T | null) => T | null)) => void;
}

interface Options {
  /** 为 false 时不发起请求（例如依赖缺失、未登录）。 */
  enabled?: boolean;
}

export function useResource<T>(
  loader: () => Promise<T>,
  deps: readonly unknown[] = [],
  options: Options = {},
): Resource<T> {
  const enabled = options.enabled ?? true;
  const loaderRef = useRef(loader);
  loaderRef.current = loader;

  const [data, setDataState] = useState<T | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [loading, setLoading] = useState<boolean>(enabled);
  const [tick, setTick] = useState(0);

  useEffect(() => {
    if (!enabled) {
      setLoading(false);
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError(null);
    loaderRef
      .current()
      .then((value) => {
        if (cancelled) return;
        setDataState(value);
        setLoading(false);
      })
      .catch((cause: unknown) => {
        if (cancelled) return;
        if (isApiError(cause) && cause.code === "ABORTED") return;
        setError(cause);
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
    // deps 由调用方声明，loader 通过 ref 取最新值，避免每次渲染都重取
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, tick, ...deps]);

  const reload = useCallback(() => setTick((value) => value + 1), []);

  const setData = useCallback((next: T | ((prev: T | null) => T | null)) => {
    setDataState((prev) => (typeof next === "function" ? (next as (p: T | null) => T | null)(prev) : next));
  }, []);

  return { data, error, loading, reload, setData };
}
