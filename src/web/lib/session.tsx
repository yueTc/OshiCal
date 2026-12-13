/**
 * 会话上下文。
 *
 * - 启动时 `GET /auth/me` 探测会话（带 cookie，无需 token）；
 * - 保存 `user / csrfToken / permissionVersion`；
 * - 登录/注册/初始化页拿到 `WebSessionView` 后调用 `setSession` 写入 csrfToken；
 * - 任意接口返回 401 会话类错误时，经 `configureApiAuth` 注入的桥接清空并跳登录页。
 */

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { clearRotatedCsrfToken, configureApiAuth, getSession, isApiError, logout as apiLogout } from "./api";
import { navigate } from "./router";
import type { WebSessionView, WebUserView } from "./types";

export type SessionStatus = "loading" | "authenticated" | "anonymous";

export interface SessionValue {
  status: SessionStatus;
  session: WebSessionView | null;
  user: WebUserView | null;
  csrfToken: string | null;
  permissionVersion: number;
  isAdmin: boolean;
  /** 登录/注册/初始化成功后写入会话。 */
  setSession: (session: WebSessionView) => void;
  /** 仅更新用户对象（改名、权限版本变化）。 */
  patchSession: (patch: Partial<Pick<WebSessionView, "user" | "permissionVersion">>) => void;
  /** 清空会话（不请求后端）。 */
  clear: () => void;
  /** 重新拉取 `/auth/me`（同步事件触发）。 */
  refresh: () => Promise<void>;
  /** 调后端登出并清空。 */
  signOut: () => Promise<void>;
}

const SessionContext = createContext<SessionValue | null>(null);

const LOGIN_ROUTE = "/login";

export function SessionProvider({ children }: { children: ReactNode }): ReactNode {
  const [session, setSessionState] = useState<WebSessionView | null>(null);
  const [status, setStatus] = useState<SessionStatus>("loading");
  const sessionRef = useRef<WebSessionView | null>(null);
  sessionRef.current = session;

  // 在渲染期就把桥接装好：子组件 effect 可能先于 Provider effect 执行
  const bridgeRef = useRef<boolean>(false);
  if (!bridgeRef.current) {
    bridgeRef.current = true;
    configureApiAuth({
      getCsrfToken: () => sessionRef.current?.csrfToken ?? null,
      onSessionExpired: () => {
        clearRotatedCsrfToken();
        setSessionState(null);
        setStatus("anonymous");
        navigate(LOGIN_ROUTE, { replace: true });
      },
    });
  }

  const setSession = useCallback((next: WebSessionView) => {
    setSessionState(next);
    setStatus("authenticated");
  }, []);

  const clear = useCallback(() => {
    clearRotatedCsrfToken();
    setSessionState(null);
    setStatus("anonymous");
  }, []);

  const patchSession = useCallback(
    (patch: Partial<Pick<WebSessionView, "user" | "permissionVersion">>) => {
      setSessionState((prev) => {
        if (!prev) return prev;
        return {
          ...prev,
          user: patch.user ?? prev.user,
          permissionVersion: patch.permissionVersion ?? prev.permissionVersion,
        };
      });
    },
    [],
  );

  const refresh = useCallback(async () => {
    try {
      const next = await getSession();
      setSessionState(next);
      setStatus("authenticated");
    } catch (error) {
      if (isApiError(error) && (error.status === 401 || error.code === "AUTH_SESSION_REQUIRED")) {
        setSessionState(null);
        setStatus("anonymous");
        return;
      }
      // 网络类错误不改变既有会话状态，交由页面提示
      if (!sessionRef.current) setStatus("anonymous");
    }
  }, []);

  const signOut = useCallback(async () => {
    try {
      await apiLogout();
    } catch {
      // 登出失败也要清理本地状态
    }
    clearRotatedCsrfToken();
    setSessionState(null);
    setStatus("anonymous");
    navigate(LOGIN_ROUTE, { replace: true });
  }, []);

  useEffect(() => {
    let cancelled = false;
    getSession()
      .then((next) => {
        if (cancelled) return;
        setSessionState(next);
        setStatus("authenticated");
      })
      .catch(() => {
        if (cancelled) return;
        setSessionState(null);
        setStatus("anonymous");
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const value = useMemo<SessionValue>(
    () => ({
      status,
      session,
      user: session?.user ?? null,
      csrfToken: session?.csrfToken ?? null,
      permissionVersion: session?.permissionVersion ?? 0,
      isAdmin: session?.user.role === "admin",
      setSession,
      patchSession,
      clear,
      refresh,
      signOut,
    }),
    [status, session, setSession, patchSession, clear, refresh, signOut],
  );

  return <SessionContext.Provider value={value}>{children}</SessionContext.Provider>;
}

/** 取用会话；未包裹 Provider 时抛错（属于编程错误，早暴露）。 */
export function useSession(): SessionValue {
  const context = useContext(SessionContext);
  if (!context) {
    throw new Error("useSession 必须在 SessionProvider 内使用");
  }
  return context;
}
