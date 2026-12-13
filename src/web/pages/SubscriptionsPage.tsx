/**
 * 我的订阅页。
 *
 * 每行三组开关（日程 / 直播提醒 / 直播数据）+ 排序（上移/下移）。
 * 所有写操作走乐观更新：先改本地缓存，请求成功后以服务端返回覆盖，失败则回滚并 Toast。
 */

import { useMemo, useState, type ReactNode } from "react";
import { Badge, Button, Checkbox, EmptyState, ErrorState, Skeleton } from "../components/ui";
import { friendlyError, updateSubscription } from "../lib/api";
import type { SubscriptionPatchBody } from "../lib/api";
import { formatDateTime } from "../lib/format";
import { useSync } from "../lib/useSync";
import { useToast } from "../lib/toast";
import type { SubscriptionView } from "../lib/types";

export function SubscriptionsPage(): ReactNode {
  const sync = useSync();
  const toast = useToast();
  const [busyId, setBusyId] = useState<number | null>(null);

  const subscriptions = sync.bootstrap?.subscriptions ?? [];
  const ordered = useMemo(
    () => subscriptions.slice().sort((a, b) => a.sortOrder - b.sortOrder),
    [subscriptions],
  );

  const patch = async (
    target: SubscriptionView,
    body: SubscriptionPatchBody,
    optimistic: (prev: SubscriptionView) => SubscriptionView,
  ) => {
    setBusyId(target.streamerId);
    const snapshot = subscriptions;
    sync.mutateLocal((prev) => ({
      ...prev,
      subscriptions: prev.subscriptions.map((item) =>
        item.streamerId === target.streamerId ? optimistic(item) : item,
      ),
    }));
    try {
      const updated = await updateSubscription(target.streamerId, {
        ...body,
        revision: body.revision ?? target.revision,
      });
      sync.mutateLocal((prev) => ({
        ...prev,
        subscriptions: prev.subscriptions.map((item) =>
          item.streamerId === updated.streamerId ? updated : item,
        ),
      }));
    } catch (cause) {
      toast.error(friendlyError(cause));
      sync.mutateLocal((prev) => ({ ...prev, subscriptions: snapshot }));
    } finally {
      setBusyId(null);
    }
  };

  const toggle = (target: SubscriptionView, key: "scheduleEnabled" | "liveNotifyEnabled" | "liveStatsEnabled") => {
    const nextValue = !target[key];
    void patch(target, { [key]: nextValue } as SubscriptionPatchBody, (item) => ({
      ...item,
      [key]: nextValue,
    }));
  };

  const move = (target: SubscriptionView, direction: -1 | 1) => {
    const index = ordered.findIndex((item) => item.streamerId === target.streamerId);
    const swapIndex = index + direction;
    if (index < 0 || swapIndex < 0 || swapIndex >= ordered.length) return;
    const other = ordered[swapIndex];
    void patch(target, { sortOrder: other.sortOrder }, (item) => ({
      ...item,
      sortOrder: other.sortOrder,
    }));
    void patch(other, { sortOrder: target.sortOrder }, (item) => ({
      ...item,
      sortOrder: target.sortOrder,
    }));
  };

  if (sync.error && !sync.bootstrap) {
    return <ErrorState error={sync.error} onRetry={() => void sync.reload()} />;
  }
  if (!sync.bootstrap) return <Skeleton lines={6} />;

  if (ordered.length === 0) {
    return (
      <EmptyState
        title="还没有订阅任何主播"
        description="去目录页订阅主播后，日程和开播提醒才会推送给你。"
        action={
          <a className="web-link" href="#/catalog">
            前往目录
          </a>
        }
      />
    );
  }

  return (
    <div className="web-stack">
      <p className="web-muted">
        共 {ordered.length} 位阅。关闭「日程」后不再接收该主播的日程；关闭「直播提醒」不再推送开播通知。
      </p>
      <div className="web-table-wrap">
        <table className="web-table">
          <caption className="web-table__caption">订阅偏好</caption>
          <thead>
            <tr>
              <th scope="col">主播</th>
              <th scope="col">目录状态</th>
              <th scope="col">日程</th>
              <th scope="col">直播提醒</th>
              <th scope="col">直播数据</th>
              <th scope="col">排序</th>
              <th scope="col">更新时间</th>
            </tr>
          </thead>
          <tbody>
            {ordered.map((item) => {
              const busy = busyId === item.streamerId;
              return (
                <tr key={item.streamerId}>
                  <td>
                    <div className="web-inline">
                      {item.avatarUrl ? (
                        <img
                          className="web-avatar web-avatar--sm"
                          src={item.avatarUrl}
                          alt=""
                          loading="lazy"
                          referrerPolicy="no-referrer"
                        />
                      ) : (
                        <span className="web-avatar web-avatar--sm web-avatar--fallback" aria-hidden="true">
                          {item.name.slice(0, 1)}
                        </span>
                      )}
                      <div>
                        <div>{item.name}</div>
                        <div className="web-muted">UID {item.mid}</div>
                      </div>
                    </div>
                  </td>
                  <td>
                    <Badge tone={item.catalogStatus === "listed" ? "ok" : "warn"}>
                      {item.catalogStatus === "listed" ? "已上架" : item.catalogStatus}
                    </Badge>
                  </td>
                  <td>
                    <Checkbox
                      label=""
                      checked={item.scheduleEnabled}
                      disabled={busy}
                      aria-label={`${item.name} 日程开关`}
                      onChange={() => toggle(item, "scheduleEnabled")}
                    />
                  </td>
                  <td>
                    <Checkbox
                      label=""
                      checked={item.liveNotifyEnabled}
                      disabled={busy}
                      aria-label={`${item.name} 直播提醒开关`}
                      onChange={() => toggle(item, "liveNotifyEnabled")}
                    />
                  </td>
                  <td>
                    <Checkbox
                      label=""
                      checked={item.liveStatsEnabled}
                      disabled={busy}
                      aria-label={`${item.name} 直播数据开关`}
                      onChange={() => toggle(item, "liveStatsEnabled")}
                    />
                  </td>
                  <td>
                    <div className="web-inline">
                      <Button size="sm" variant="subtle" disabled={busy} onClick={() => move(item, -1)}>
                        ↑
                      </Button>
                      <Button size="sm" variant="subtle" disabled={busy} onClick={() => move(item, 1)}>
                        ↓
                      </Button>
                    </div>
                  </td>
                  <td className="web-muted">{formatDateTime(item.updatedAt)}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}
