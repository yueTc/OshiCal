/**
 * 公告页：展示已发布公告，支持单条已读与全部已读。
 */

import { useState, type ReactNode } from "react";
import { Badge, Button, EmptyState, ErrorState, Skeleton } from "../components/ui";
import {
  friendlyError,
  listAnnouncements,
  markAllAnnouncementsRead,
  markAnnouncementRead,
} from "../lib/api";
import { formatDateTime } from "../lib/format";
import { useResource } from "../lib/useResource";
import { useToast } from "../lib/toast";
import { useSync } from "../lib/useSync";
import type { AnnouncementView } from "../lib/types";

export function AnnouncementsPage(): ReactNode {
  const toast = useToast();
  const sync = useSync();
  const list = useResource<AnnouncementView[]>(() => listAnnouncements(), []);
  const [busy, setBusy] = useState<number | null>(null);
  const [markingAll, setMarkingAll] = useState(false);

  const items = (list.data ?? []).slice().sort((a, b) => {
    if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
    return (b.publishedAt ?? b.createdAt).localeCompare(a.publishedAt ?? a.createdAt);
  });
  const unread = items.filter((item) => !item.readAt).length;

  const markOne = async (item: AnnouncementView) => {
    if (item.readAt) return;
    setBusy(item.id);
    try {
      await markAnnouncementRead(item.id);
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
      await markAllAnnouncementsRead();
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
        <span className="web-toolbar__meta">
          {items.length} 条公告{unread > 0 ? ` · ${unread} 条未读` : ""}
        </span>
        <Button variant="subtle" loading={markingAll} disabled={unread === 0} onClick={() => void markAll()}>
          全部已读
        </Button>
      </div>

      {list.loading ? <Skeleton lines={5} /> : null}
      {list.error ? <ErrorState error={list.error} onRetry={() => void list.reload()} /> : null}
      {!list.loading && !list.error && items.length === 0 ? (
        <EmptyState title="暂无公告" description="管理员发布公告后会出现在这里。" />
      ) : null}

      <div className="web-stack">
        {items.map((item) => (
          <article key={item.id} className={`web-card${item.readAt ? "" : " web-card--unread"}`}>
            <header className="web-card__header">
              <div>
                <h2 className="web-card__title">
                  {item.pinned ? <Badge tone="info">置顶</Badge> : null}
                  {item.title}
                  {item.readAt ? null : <Badge tone="warn">未读</Badge>}
                </h2>
                <p className="web-muted">
                  发布于 {formatDateTime(item.publishedAt ?? item.createdAt)}
                </p>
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
          </article>
        ))}
      </div>
    </div>
  );
}
