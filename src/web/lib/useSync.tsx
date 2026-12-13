/**
 * 同步层：WebSocket + bootstrap 缓存。
 *
 * 服务端行为（契约 §9.6）：
 * - 连上立刻下发 `hello`，随后每 1s 推 `changes`，每 5s 复查会话；
 * - 会话撤销/停用 → 关闭码 4401；权限版本变化 → `auth_context_changed`；
 * - `access_revoked` 表示某些主播的写权限被收回。
 *
 * 客户端策略：
 * - 指数退避重连 1s → 30s（上限），页面隐藏时不主动断开；
 * - `changes` 按实体类型合并进 bootstrap 缓存，无法合并的实体触发一次重新 bootstrap；
 * - `auth_context_changed` / `access_revoked` → 重新 `GET /sync/bootstrap`；
 * - 40s 内没有任何下行消息视为死连接，主动重连。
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
import { ackChanges, getBootstrap, isApiError, webSocketUrl } from "./api";
import { navigate } from "./router";
import { useSession } from "./session";
import type {
  AnnouncementView,
  CatalogEntryView,
  ChangeKind,
  JsonValue,
  NotificationView,
  Schedule,
  SubscriptionView,
  WebBootstrap,
  WebChangeEntry,
} from "./types";

export type SyncStatus = "idle" | "connecting" | "live" | "offline";

export interface SyncValue {
  bootstrap: WebBootstrap | null;
  /** WebSocket 连接状态。 */
  status: SyncStatus;
  /** bootstrap 请求错误（页面据此渲染错误态）。 */
  error: unknown;
  loading: boolean;
  /** 当前已确认的游标。 */
  cursor: number;
  unreadNotifications: number;
  unreadAnnouncements: number;
  /** 重新拉取 bootstrap（写操作成功后调用）。 */
  reload: () => Promise<void>;
  /** 本地乐观写入；失败时调用方用 reload 回滚。 */
  mutateLocal: (updater: (prev: WebBootstrap) => WebBootstrap) => void;
  /** 最近一次下行消息时间（调试用）。 */
  lastEventAt: string | null;
}

const SyncContext = createContext<SyncValue | null>(null);

const BASE_DELAY_MS = 1000;
const MAX_DELAY_MS = 30_000;
const IDLE_TIMEOUT_MS = 40_000;
const WS_CLOSE_SESSION_INVALID = 4401;

// ---------------------------------------------------------------------------
// 合并工具
// ---------------------------------------------------------------------------

function pickRecord(payload: JsonValue): Record<string, JsonValue> | null {
  if (payload && typeof payload === "object" && !Array.isArray(payload)) return payload;
  return null;
}

function readNumber(record: Record<string, JsonValue>, key: string): number | null {
  const value = record[key];
  return typeof value === "number" ? value : null;
}

function upsertBy<T>(list: T[], item: T, key: (value: T) => number): T[] {
  const index = list.findIndex((entry) => key(entry) === key(item));
  if (index === -1) return [...list, item];
  const next = list.slice();
  next[index] = item;
  return next;
}

function removeBy<T>(list: T[], id: number, key: (value: T) => number): T[] {
  return list.filter((entry) => key(entry) !== id);
}

function sortByOrder<T extends { sortOrder: number }>(list: T[]): T[] {
  return list.slice().sort((a, b) => a.sortOrder - b.sortOrder);
}

function sortSchedules(list: Schedule[]): Schedule[] {
  return list.slice().sort((a, b) => a.startAt.localeCompare(b.startAt));
}

function normalizeKind(change: WebChangeEntry): ChangeKind | null {
  const kind = change.kind || change.entityType;
  switch (kind) {
    case "catalog":
    case "subscription":
    case "schedule":
    case "application":
    case "announcement":
    case "notification":
    case "feedback":
    case "manager":
    case "account":
      return kind;
    default:
      return null;
  }
}

/**
 * 把一条变更合并进缓存。返回 `null` 表示该实体无法局部合并，需要整体重新 bootstrap。
 */
function applyChange(state: WebBootstrap, change: WebChangeEntry): WebBootstrap | null {
  const kind = normalizeKind(change);
  if (!kind) return null;
  const record = pickRecord(change.payload);
  const entityId = Number.parseInt(change.entityId, 10);
  const deleting = change.operation === "delete";

  switch (kind) {
    case "catalog": {
      const streamerId = record ? (readNumber(record, "streamerId") ?? entityId) : entityId;
      if (!Number.isFinite(streamerId)) return null;
      if (deleting) {
        return { ...state, catalog: removeBy(state.catalog, streamerId, (item) => item.streamerId) };
      }
      if (!record) return null;
      const entry = record as unknown as CatalogEntryView;
      return { ...state, catalog: sortByOrder(upsertBy(state.catalog, entry, (item) => item.streamerId)) };
    }
    case "subscription": {
      const streamerId = record ? (readNumber(record, "streamerId") ?? entityId) : entityId;
      if (!Number.isFinite(streamerId)) return null;
      if (deleting) {
        return {
          ...state,
          subscriptions: removeBy(state.subscriptions, streamerId, (item) => item.streamerId),
        };
      }
      if (!record) return null;
      const view = record as unknown as SubscriptionView;
      return {
        ...state,
        subscriptions: sortByOrder(upsertBy(state.subscriptions, view, (item) => item.streamerId)),
      };
    }
    case "schedule": {
      if (deleting) {
        if (!Number.isFinite(entityId)) return null;
        return { ...state, schedules: removeBy(state.schedules, entityId, (item) => item.id) };
      }
      if (!record) return null;
      const view = record as unknown as Schedule;
      if (typeof view.id !== "number") return null;
      return { ...state, schedules: sortSchedules(upsertBy(state.schedules, view, (item) => item.id)) };
    }
    case "announcement": {
      if (deleting) {
        if (!Number.isFinite(entityId)) return null;
        const announcements = removeBy(state.announcements, entityId, (item) => item.id);
        return {
          ...state,
          announcements,
          unreadAnnouncementCount: announcements.filter((item) => item.readAt === null).length,
        };
      }
      if (!record) return null;
      const view = record as unknown as AnnouncementView;
      if (typeof view.id !== "number") return null;
      // 服务端推送的公告视图可能不带个人 readAt，保留已有已读状态
      const previous = state.announcements.find((item) => item.id === view.id);
      const merged: AnnouncementView = { ...view, readAt: view.readAt ?? previous?.readAt ?? null };
      const announcements = upsertBy(state.announcements, merged, (item) => item.id);
      return {
        ...state,
        announcements,
        unreadAnnouncementCount: announcements.filter((item) => item.readAt === null).length,
      };
    }
    case "notification": {
      if (deleting) {
        if (!Number.isFinite(entityId)) return null;
        const notifications = removeBy(state.notifications, entityId, (item) => item.id);
        return {
          ...state,
          notifications,
          unreadNotificationCount: notifications.filter((item) => item.readAt === null).length,
        };
      }
      if (!record) return null;
      const view = record as unknown as NotificationView;
      if (typeof view.id !== "number") return null;
      const notifications = upsertBy(state.notifications, view, (item) => item.id);
      return {
        ...state,
        notifications,
        unreadNotificationCount: notifications.filter((item) => item.readAt === null).length,
      };
    }
    default:
      // application / feedback / manager / account 无法局部合并，交给整表重取
      return null;
  }
}

// ---------------------------------------------------------------------------
// Provider
// ---------------------------------------------------------------------------

export function SyncProvider({ children }: { children: ReactNode }): ReactNode {
  const session = useSession();
  const sessionStatus = session.status;
  // 这两个回调在 Provider 内是稳定引用（useCallback []），可安全用于 effect 依赖
  const clearSession = session.clear;
  const patchSession = session.patchSession;
  const [bootstrap, setBootstrap] = useState<WebBootstrap | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [loading, setLoading] = useState(false);
  const [status, setStatus] = useState<SyncStatus>("idle");
  const [lastEventAt, setLastEventAt] = useState<string | null>(null);
  const cursorRef = useRef(0);
  const bootstrapRef = useRef<WebBootstrap | null>(null);
  bootstrapRef.current = bootstrap;
  const reloadInFlight = useRef(false);
  const pendingReload = useRef(false);

  const load = useCallback(async () => {
    if (reloadInFlight.current) {
      pendingReload.current = true;
      return;
    }
    reloadInFlight.current = true;
    setLoading(true);
    try {
      const next = await getBootstrap();
      cursorRef.current = next.cursor;
      setBootstrap(next);
      setError(null);
    } catch (cause) {
      setError(cause);
    } finally {
      reloadInFlight.current = false;
      setLoading(false);
      if (pendingReload.current) {
        pendingReload.current = false;
        void load();
      }
    }
  }, []);

  const mutateLocal = useCallback((updater: (prev: WebBootstrap) => WebBootstrap) => {
    setBootstrap((prev) => (prev ? updater(prev) : prev));
  }, []);

  // 登录态变化时步 bootstrap
  useEffect(() => {
    if (sessionStatus === "authenticated") {
      void load();
    } else if (sessionStatus === "anonymous") {
      setBootstrap(null);
      setError(null);
      setStatus("idle");
    }
  }, [sessionStatus, load]);

  // WebSocket 生命周期
  useEffect(() => {
    if (sessionStatus !== "authenticated") return;

    let disposed = false;
    let socket: WebSocket | null = null;
    let attempt = 0;
    let retryTimer: number | undefined;
    let lastMessage = Date.now();

    const scheduleRetry = () => {
      if (disposed) return;
      setStatus("offline");
      const delay = Math.min(MAX_DELAY_MS, BASE_DELAY_MS * 2 ** attempt);
      attempt += 1;
      retryTimer = window.setTimeout(() => {
        if (!disposed) connect();
      }, delay);
    };

    const handleChanges = (changes: WebChangeEntry[], cursor: number) => {
      const current = bootstrapRef.current;
      if (current) {
        let next: WebBootstrap | null = current;
        let needsReload = false;
        for (const change of changes) {
          if (!next) {
            needsReload = true;
            break;
          }
          const merged = applyChange(next, change);
          if (!merged) needsReload = true;
          next = merged;
        }
        if (next) setBootstrap({ ...next, cursor, latestSeq: Math.max(next.latestSeq, cursor) });
        if (needsReload) void load();
      }
      cursorRef.current = cursor;
      // 确认游标（后端记录 device.lastAckSeq），失败不影响本地
      ackChanges(cursor).catch(() => undefined);
    };

    const connect = () => {
      if (disposed) return;
      setStatus("connecting");
      let ws: WebSocket;
      try {
        ws = new WebSocket(webSocketUrl());
      } catch {
        scheduleRetry();
        return;
      }
      socket = ws;
      lastMessage = Date.now();

      ws.onopen = () => {
        attempt = 0;
        setStatus("live");
      };

      ws.onmessage = (event: MessageEvent<string>) => {
        lastMessage = Date.now();
        setLastEventAt(new Date().toISOString());
        let payload: unknown;
        try {
          payload = JSON.parse(event.data) as unknown;
        } catch {
          return;
        }
        if (!payload || typeof payload !== "object") return;
        const message = payload as Record<string, unknown>;
        switch (message.type) {
          case "hello":
            setStatus("live");
            break;
          case "changes": {
            const changes = Array.isArray(message.changes) ? (message.changes as WebChangeEntry[]) : [];
            const cursor = typeof message.cursor === "number" ? message.cursor : cursorRef.current;
            handleChanges(changes, cursor);
            break;
          }
          case "auth_context_changed": {
            if (typeof message.permissionVersion === "number") {
              patchSession({ permissionVersion: message.permissionVersion });
            }
            void load();
            break;
          }
          case "access_revoked":
            void load();
            break;
          default:
            break;
        }
      };

      ws.onerror = () => {
        // onclose 会紧随其后，重连逻辑放在那里
      };

      ws.onclose = (event: CloseEvent) => {
        socket = null;
        if (disposed) return;
        if (event.code === WS_CLOSE_SESSION_INVALID) {
          // 会话被撤销/停用：清空并回登录页
          clearSession();
          navigate("/login", { replace: true });
          return;
        }
        scheduleRetry();
      };
    };

    const idleCheck = window.setInterval(() => {
      if (disposed) return;
      if (socket && socket.readyState === WebSocket.OPEN && Date.now() - lastMessage > IDLE_TIMEOUT_MS) {
        socket.close();
      }
    }, 10_000);

    connect();

    return () => {
      disposed = true;
      window.clearTimeout(retryTimer);
      window.clearInterval(idleCheck);
      if (socket) {
        socket.onclose = null;
        socket.close();
      }
    };
  }, [sessionStatus, clearSession, patchSession, load]);

  const value = useMemo<SyncValue>(
    () => ({
      bootstrap,
      status,
      error,
      loading,
      cursor: bootstrap?.cursor ?? 0,
      unreadNotifications: bootstrap?.unreadNotificationCount ?? 0,
      unreadAnnouncements: bootstrap?.unreadAnnouncementCount ?? 0,
      reload: load,
      mutateLocal,
      lastEventAt,
    }),
    [bootstrap, status, error, loading, load, mutateLocal, lastEventAt],
  );

  return <SyncContext.Provider value={value}>{children}</SyncContext.Provider>;
}

/** 取用同步缓存。 */
export function useSync(): SyncValue {
  const context = useContext(SyncContext);
  if (!context) {
    throw new Error("useSync 必须在 SyncProvider 内使用");
  }
  return context;
}

/** 会话错误是否属于「需要重新登录」。 */
export function isSessionError(error: unknown): boolean {
  return isApiError(error) && error.status === 401;
}
