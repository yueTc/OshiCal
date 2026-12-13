/**
 * 管理端 · 工单：按状态筛选、分页，查看详情、回复并改变工单状态。
 */

import { useState, type FormEvent, type ReactNode } from "react";
import {
  Badge,
  Button,
  DataTable,
  ErrorState,
  Field,
  Modal,
  Pagination,
  Select,
  Skeleton,
  TextArea,
  type Column,
} from "../components/ui";
import {
  adminGetFeedback,
  adminListFeedback,
  adminReplyFeedback,
  adminSetFeedbackStatus,
  friendlyError,
} from "../lib/api";
import { formatDateTime } from "../lib/format";
import { useResource } from "../lib/useResource";
import { useToast } from "../lib/toast";
import type { FeedbackCategory, FeedbackStatus, FeedbackTicketView, Page } from "../lib/types";

const LIMIT = 20;

const STATUS_LABEL: Record<FeedbackStatus, string> = {
  new: "待处理",
  in_progress: "处理中",
  resolved: "已解决",
  rejected: "已驳回",
};

const STATUS_TONE: Record<FeedbackStatus, "ok" | "warn" | "danger" | "muted" | "info"> = {
  new: "warn",
  in_progress: "info",
  resolved: "ok",
  rejected: "danger",
};

const CATEGORY_LABEL: Record<FeedbackCategory, string> = {
  bug: "缺陷",
  feature: "功能建议",
  schedule: "日程问题",
  account: "账号问题",
  other: "其他",
};

/** 后端回传的 category 为普通字符串，未知值原样显示。 */
function categoryLabel(value: string): string {
  const known = CATEGORY_LABEL[value as FeedbackCategory];
  return known ?? value;
}

export function AdminFeedbackPage(): ReactNode {
  const toast = useToast();
  const [status, setStatus] = useState<"" | FeedbackStatus>("");
  const [page, setPage] = useState(1);
  const [tick, setTick] = useState(0);
  const [openId, setOpenId] = useState<number | null>(null);
  const [reply, setReply] = useState("");
  const [replying, setReplying] = useState(false);
  const [nextStatus, setNextStatus] = useState<FeedbackStatus>("in_progress");
  const [savingStatus, setSavingStatus] = useState(false);

  const list = useResource<Page<FeedbackTicketView>>(
    () =>
      adminListFeedback({
        status: status || undefined,
        limit: LIMIT,
        offset: (page - 1) * LIMIT,
      }),
    [status, page, tick],
  );

  const detail = useResource<FeedbackTicketView>(
    // enabled=false 时不会真正发起请求，openId 兜底为 0
    () => adminGetFeedback(openId ?? 0),
    [openId, tick],
    { enabled: openId !== null },
  );

  const openTicket = (ticket: FeedbackTicketView) => {
    setOpenId(ticket.id);
    setReply("");
    setNextStatus(ticket.status === "new" ? "in_progress" : ticket.status);
  };

  const submitReply = async (event: FormEvent) => {
    event.preventDefault();
    if (openId === null) return;
    setReplying(true);
    try {
      // 接口只返回新增的这条回复，工单详情靠 tick 触发重新拉取。
      await adminReplyFeedback(openId, { body: reply.trim() });
      setReply("");
      toast.success("回复已发送");
      setTick((value) => value + 1);
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setReplying(false);
    }
  };

  const saveStatus = async () => {
    if (openId === null) return;
    setSavingStatus(true);
    try {
      const updated = await adminSetFeedbackStatus(openId, nextStatus);
      detail.setData(updated);
      toast.success("状态已更新");
      setTick((value) => value + 1);
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setSavingStatus(false);
    }
  };

  const columns: Array<Column<FeedbackTicketView>> = [
    {
      key: "subject",
      header: "工单",
      render: (item) => (
        <div>
          <div className="web-inline">
            <strong>{item.subject}</strong>
            <Badge tone={STATUS_TONE[item.status]}>{STATUS_LABEL[item.status]}</Badge>
            {item.priority ? <Badge tone="muted">P{item.priority}</Badge> : null}
          </div>
          <div className="web-muted">
            #{item.id} · {categoryLabel(item.category)} · {item.userEmail}
          </div>
        </div>
      ),
    },
    {
      key: "updated",
      header: "最近更新",
      render: (item) => formatDateTime(item.updatedAt),
      width: "170px",
    },
    {
      key: "actions",
      header: "",
      align: "right",
      width: "120px",
      render: (item) => (
        <Button size="sm" variant="subtle" onClick={() => openTicket(item)}>
          处理
        </Button>
      ),
    },
  ];

  const current = openId === null ? null : detail.data;

  return (
    <div className="web-stack">
      <div className="web-toolbar web-toolbar--filters">
        <Field label="状态" htmlFor="admin-feedback-status">
          <Select
            id="admin-feedback-status"
            value={status}
            onChange={(event) => {
              setStatus(event.target.value as "" | FeedbackStatus);
              setPage(1);
            }}
          >
            <option value="">全部</option>
            {(Object.keys(STATUS_LABEL) as FeedbackStatus[]).map((key) => (
              <option key={key} value={key}>
                {STATUS_LABEL[key]}
              </option>
            ))}
          </Select>
        </Field>
        <Button variant="subtle" onClick={() => setTick((value) => value + 1)}>
          刷新
        </Button>
      </div>

      {list.loading ? <Skeleton lines={5} /> : null}
      {list.error ? <ErrorState error={list.error} onRetry={() => void list.reload()} /> : null}
      {!list.loading && !list.error && list.data ? (
        <>
          <DataTable
            columns={columns}
            rows={list.data.items}
            rowKey={(item) => item.id}
            caption={`共 ${list.data.total} 个工单`}
          />
          <Pagination
            page={page}
            limit={list.data.limit || LIMIT}
            total={list.data.total}
            onChange={setPage}
          />
        </>
      ) : null}

      <Modal
        open={openId !== null}
        title={current ? `${current.subject}` : "工单详情"}
        onClose={() => setOpenId(null)}
        footer={
          <div className="web-inline web-inline--end">
            <Button variant="subtle" onClick={() => setOpenId(null)}>
              关闭
            </Button>
          </div>
        }
      >
        {detail.loading ? <Skeleton lines={4} /> : null}
        {detail.error ? <ErrorState error={detail.error} onRetry={() => detail.reload()} /> : null}
        {current ? (
          <div className="web-stack">
            <p className="web-muted">
              #{current.id} · {categoryLabel(current.category)} · {current.userEmail} · 创建于{" "}
              {formatDateTime(current.createdAt)}
            </p>
            <p className="web-card__body web-card__body--pre">{current.body}</p>

            <div className="web-inline">
              <Select
                aria-label="工单状态"
                value={nextStatus}
                onChange={(event) => setNextStatus(event.target.value as FeedbackStatus)}
              >
                {(Object.keys(STATUS_LABEL) as FeedbackStatus[]).map((key) => (
                  <option key={key} value={key}>
                    {STATUS_LABEL[key]}
                  </option>
                ))}
              </Select>
              <Button variant="subtle" loading={savingStatus} onClick={() => void saveStatus()}>
                更新状态
              </Button>
            </div>

            <h3 className="web-subtitle">对话记录</h3>
            {current.replies.length === 0 ? (
              <p className="web-muted">暂无回复。</p>
            ) : (
              <ul className="web-stack web-replies">
                {current.replies.map((item) => (
                  <li key={item.id} className={`web-reply${item.isAdmin ? " web-reply--admin" : ""}`}>
                    <div className="web-reply__meta">
                      <span>{item.authorDisplayName || `用户 #${item.authorId}`}</span>
                      {item.isAdmin ? <Badge tone="info">管理员</Badge> : null}
                      <span className="web-muted">{formatDateTime(item.createdAt)}</span>
                    </div>
                    <p className="web-card__body web-card__body--pre">{item.body}</p>
                  </li>
                ))}
              </ul>
            )}

            <form className="web-form" onSubmit={submitReply}>
              <Field label="回复用户" htmlFor="admin-reply" required>
                <TextArea
                  id="admin-reply"
                  rows={3}
                  value={reply}
                  onChange={(event) => setReply(event.target.value)}
                  required
                />
              </Field>
              <div className="web-inline web-inline--end">
                <Button variant="primary" loading={replying} onClick={(event) => void submitReply(event)}>
                  发送回复
                </Button>
              </div>
            </form>
          </div>
        ) : null}
      </Modal>
    </div>
  );
}
