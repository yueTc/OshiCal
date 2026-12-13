/**
 * 通知页：按「全部 / 未读」筛选，支持单条已读与全部已读。
 */

import { useMemo, useState, type ReactNode } from "react";
import { Badge, Button, EmptyState, ErrorState, Skeleton } from "../components/ui";
import {
  friendlyError,
  listNotifications,
  markAllNotificationsRead,
  markNotificationRead,
} from "../lib/api";
import { formatRelative } from "../lib/format";
import { useResource } from "../lib/useResource";
import { useToast } from "../lib/toast";
import { useSync } from "../lib/useSync";
import type { NotificationKind, NotificationView } from "../lib/types";

const KIND_LABEL: Record<NotificationKind, string> = {
  feedback_reply: "工单回复",
  application_update: "申请进展",
  manager_assignment: "授权变更",
  account_security: "账号安全",
  system: "系统",
};

type Filter = "all" | "unread";

export function NotificationsPage(): ReactNode {
  const toast = useToast();
  const sync = useSync();
  const list = useResource<NotificationView[]>(() => listNotifications(), []);
  const [filter, setFilter] = useState<Filter>("all");
  const [busy, setBusy] = useState<number | null>(null);
  const [markingAll, setMarkingAll] = useState(false);

  const items = useMemo(() => {
    const all = (list.data ?? []).slice().sort((a, b) => b.createdAt.localeCompare(a.createdAt));
    return filter === "unread" ? all.filter((item) => !item.readAt) : all;
  }, [list.data, filter]);
  const unread = (list.data ?? []).filter((item) => !item.readAt).length;

  const markOne = async (item: NotificationView) => {
    if (item.readAt) return;
    setBusy(item.id);
    try {
      await markNotificationRead(item.id);
      list.setData(
        (list.data ?? []).map((entry) =>
          entry.id === item.id ? { ...entry, readAt: new Date().toISOString() } : entry,
        ),
      );
      await sync.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setBusy(null);
    }
  };

  const markAll = async () => {
    setMarkingAll(true);
    try {
      await markAllNotificationsRead();
      toast.success("已全部标记为读");
      await list.reload();
      await sync.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setMarkingAll(false);
    }
  };

  return (
    <div className="web-stack">
      <div className="web-toolbar">
        <div className="web-inline">
          <Button
            size="sm"
            variant={filter === "all" ? "primary" : "subtle"}
            onClick={() => setFilter("all")}
          >
            全部
          </Button>
          <Button
            size="sm"
            variant={filter === "unread" ? "primary" : "subtle"}
            onClick={() => setFilter("unread")}
          >
            未读 {unread > 0 ? `(${unread})` : ""}
          </Button>
        </div>
        <Button variant="subtle" loading={markingAll} disabled={unread === 0} onClick={() => void markAll()}>
          全部已读
        </Button>
      </div>

      {list.loading ? <Skeleton lines={5} /> : null}
      {list.error ? <ErrorState error={list.error} onRetry={() => void list.reload()} /> : null}
      {!list.loading && !list.error && items.length === 0 ? (
        <EmptyState
          title={filter === "unread" ? "没有未读通知" : "暂无通知"}
          description="工单回复、申请审核和授权变更都会在这里提醒你。"
        />
      ) : null}

      <ul className="web-stack web-notify">
        {items.map((item) => (
          <li key={item.id} className={`web-card web-notify__item${item.readAt ? "" : " web-card--unread"}`}>
            <header className="web-card__header">
              <div>
                <h2 className="web-card__title">
                  <Badge tone="muted">{KIND_LABEL[item.kind]}</Badge>
                  {item.title}
                  {item.readAt ? null : <Badge tone="warn">未读</Badge>}
                </h2>
                <p className="web-muted">{formatRelative(item.createdAt)}</p>
              </div>
              {item.readAt ? null : (
                <Button
                  size="sm"
                  variant="subtle"
                  loading={busy === item.id}
                  onClick={() => void markOne(item)}
                >
                  标记已读
                </Button>
              )}
            </header>
            <p className="web-card__body web-card__body--pre">{item.body}</p>
          </li>
        ))}
      </ul>
    </div>
  );
}
