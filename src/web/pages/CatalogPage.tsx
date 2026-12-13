/**
 * 主播目录页。
 *
 * 数据来自同步缓存（`GET /sync/bootstrap` 的 `catalog` + `subscriptions`），
 * WebSocket 的 catalog/subscription 变更会自动合并，无需手动刷新。
 * 订阅/取消订阅做乐观更新，失败回滚并 Toast。
 */

import { useMemo, useState, type ReactNode } from "react";
import {
  Badge,
  Button,
  EmptyState,
  ErrorState,
  Skeleton,
} from "../components/ui";
import { createSubscription, deleteSubscription, friendlyError } from "../lib/api";
import { useSync } from "../lib/useSync";
import { useToast } from "../lib/toast";
import type { CatalogEntryView, CatalogStatus, SubscriptionView } from "../lib/types";

const STATUS_LABEL: Record<CatalogStatus, string> = {
  draft: "草稿",
  listed: "已上架",
  unlisted: "已下架",
  archived: "已归档",
};

const STATUS_TONE: Record<CatalogStatus, "ok" | "warn" | "muted" | "danger"> = {
  draft: "muted",
  listed: "ok",
  unlisted: "warn",
  archived: "danger",
};

export function CatalogPage(): ReactNode {
  const sync = useSync();
  const toast = useToast();
  const [keyword, setKeyword] = useState("");
  const [pending, setPending] = useState<number | null>(null);

  const catalog = sync.bootstrap?.catalog ?? [];
  const subscriptions = sync.bootstrap?.subscriptions ?? [];

  const subscribedIds = useMemo(
    () => new Set(subscriptions.map((item) => item.streamerId)),
    [subscriptions],
  );

  const visible = useMemo(() => {
    const text = keyword.trim().toLowerCase();
    const list = catalog.filter((entry) => entry.catalogStatus === "listed");
    if (!text) return list;
    return list.filter(
      (entry) =>
        entry.name.toLowerCase().includes(text) ||
        entry.mid.toLowerCase().includes(text) ||
        (entry.roomId ?? "").toLowerCase().includes(text),
    );
  }, [catalog, keyword]);

  const subscribe = async (entry: CatalogEntryView) => {
    setPending(entry.streamerId);
    const optimistic: SubscriptionView = {
      streamerId: entry.streamerId,
      mid: entry.mid,
      name: entry.name,
      avatarUrl: entry.avatarUrl,
      roomId: entry.roomId,
      liveUrl: entry.liveUrl,
      catalogStatus: entry.catalogStatus,
      scheduleEnabled: true,
      liveNotifyEnabled: true,
      liveStatsEnabled: true,
      sortOrder: subscriptions.length,
      revision: 0,
      createdAt: entry.createdAt,
      updatedAt: entry.updatedAt,
    };
    sync.mutateLocal((prev) => ({
      ...prev,
      subscriptions: [...prev.subscriptions, optimistic].sort((a, b) => a.sortOrder - b.sortOrder),
    }));
    try {
      await createSubscription({ streamerId: entry.streamerId });
      toast.success(`已订阅 ${entry.name}`);
    } catch (cause) {
      toast.error(friendlyError(cause));
      // 回滚：以服务端为准
      await sync.reload();
    } finally {
      setPending(null);
    }
  };

  const unsubscribe = async (streamerId: number, name: string) => {
    setPending(streamerId);
    const snapshot = subscriptions;
    sync.mutateLocal((prev) => ({
      ...prev,
      subscriptions: prev.subscriptions.filter((item) => item.streamerId !== streamerId),
    }));
    try {
      await deleteSubscription(streamerId);
      toast.success(`已取消订阅 ${name}`);
    } catch (cause) {
      toast.error(friendlyError(cause));
      sync.mutateLocal((prev) => ({ ...prev, subscriptions: snapshot }));
    } finally {
      setPending(null);
    }
  };

  if (sync.error && !sync.bootstrap) {
    return <ErrorState error={sync.error} onRetry={() => void sync.reload()} />;
  }

  if (!sync.bootstrap) {
    return (
      <div className="web-stack">
        <Skeleton lines={2} />
        <div className="web-grid web-grid--cards">
          {Array.from({ length: 6 }).map((_, index) => (
            <div key={index} className="web-card">
              <Skeleton lines={3} />
            </div>
          ))}
        </div>
      </div>
    );
  }

  return (
    <div className="web-stack">
      <div className="web-toolbar">
        <div className="web-field web-field--inline">
          <label className="web-field__label" htmlFor="catalog-search">
            搜索主播
          </label>
          <input
            id="catalog-search"
            className="web-input"
            type="search"
            placeholder="昵称 / UID / 房间号"
            value={keyword}
            onChange={(event) => setKeyword(event.target.value)}
          />
        </div>
        <span className="web-toolbar__meta">
          共 {visible.length} 位 · 已订阅 {subscriptions.length} 位
        </span>
      </div>

      {visible.length === 0 ? (
        <EmptyState
          title={catalog.length === 0 ? "目录还是空的" : "没有匹配的主播"}
          description={
            catalog.length === 0
              ? "管理员上架主播后会出现在这里，也可以提交主播申请。"
              : "换个关键词试试，或者提交主播申请。"
          }
        />
      ) : (
        <div className="web-grid web-grid--cards">
          {visible.map((entry) => {
            const subscribed = subscribedIds.has(entry.streamerId);
            const busy = pending === entry.streamerId;
            return (
              <article key={entry.streamerId} className="web-card web-catalog-card">
                <div className="web-catalog-card__head">
                  {entry.avatarUrl ? (
                    <img
                      className="web-avatar"
                      src={entry.avatarUrl}
                      alt=""
                      loading="lazy"
                      referrerPolicy="no-referrer"
                    />
                  ) : (
                    <span className="web-avatar web-avatar--fallback" aria-hidden="true">
                      {entry.name.slice(0, 1)}
                    </span>
                  )}
                  <div className="web-catalog-card__meta">
                    <h3 className="web-catalog-card__name" title={entry.name}>
                      {entry.name}
                    </h3>
                    <p className="web-catalog-card__sub">UID {entry.mid}</p>
                  </div>
                </div>
                <div className="web-catalog-card__body">
                  <span className="web-muted">
                    {entry.roomId ? `直播间 ${entry.roomId}` : "未绑定直播间"}
                  </span>
                  {entry.catalogStatus === "listed" ? null : (
                    <Badge tone={STATUS_TONE[entry.catalogStatus]}>
                      {STATUS_LABEL[entry.catalogStatus]}
                    </Badge>
                  )}
                </div>
                <div className="web-catalog-card__foot">
                  {entry.liveUrl ? (
                    <a className="web-link" href={entry.liveUrl} target="_blank" rel="noreferrer">
                      打开直播间
                    </a>
                  ) : (
                    <span />
                  )}
                  {subscribed ? (
                    <Button
                      variant="subtle"
                      size="sm"
                      loading={busy}
                      onClick={() => void unsubscribe(entry.streamerId, entry.name)}
                    >
                      取消订阅
                    </Button>
                  ) : (
                    <Button
                      variant="primary"
                      size="sm"
                      loading={busy}
                      onClick={() => void subscribe(entry)}
                    >
                      订阅
                    </Button>
                  )}
                </div>
              </article>
            );
          })}
        </div>
      )}
    </div>
  );
}
