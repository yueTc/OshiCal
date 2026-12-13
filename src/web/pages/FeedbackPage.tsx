/**
 * 工单页：左侧工单列表，右侧详情与回复；支持新建工单。
 *
 * 选中工单通过 hash 查询串传递（`#/feedback?id=12`），刷新后仍能恢复。
 */

import { useState, type FormEvent, type ReactNode } from "react";
import {
  Badge,
  Button,
  EmptyState,
  ErrorState,
  Field,
  Modal,
  Select,
  Skeleton,
  TextArea,
  TextInput,
} from "../components/ui";
import {
  createFeedback,
  createFeedbackReply,
  friendlyError,
  getFeedback,
  listFeedback,
} from "../lib/api";
import { formatDateTime, formatRelative } from "../lib/format";
import { navigateWithQuery, useRoute } from "../lib/router";
import { useResource } from "../lib/useResource";
import { useToast } from "../lib/toast";
import type { FeedbackCategory, FeedbackStatus, FeedbackTicketView } from "../lib/types";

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

export function FeedbackPage(): ReactNode {
  const route = useRoute();
  const toast = useToast();
  const list = useResource<FeedbackTicketView[]>(() => listFeedback(), []);
  const selectedId = Number.parseInt(route.query.get("id") ?? "", 10);
  const hasSelection = Number.isFinite(selectedId);
  const detail = useResource<FeedbackTicketView>(() => getFeedback(selectedId), [selectedId], {
    enabled: hasSelection,
  });

  const [createOpen, setCreateOpen] = useState(false);
  const [category, setCategory] = useState<FeedbackCategory>("bug");
  const [subject, setSubject] = useState("");
  const [body, setBody] = useState("");
  const [formError, setFormError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [reply, setReply] = useState("");
  const [replying, setReplying] = useState(false);

  const select = (id: number) => {
    setReply("");
    navigateWithQuery("/feedback", { id });
  };

  const submitCreate = async (event: FormEvent) => {
    event.preventDefault();
    setFormError(null);
    setSubmitting(true);
    try {
      const created = await createFeedback({
        category,
        subject: subject.trim(),
        body: body.trim(),
      });
      toast.success("工单已提交");
      setCreateOpen(false);
      setSubject("");
      setBody("");
      await list.reload();
      if (typeof created.id === "number") select(created.id);
    } catch (cause) {
      setFormError(friendlyError(cause));
    } finally {
      setSubmitting(false);
    }
  };

  const submitReply = async (event: FormEvent) => {
    event.preventDefault();
    if (!hasSelection) return;
    setReplying(true);
    try {
      await createFeedbackReply(selectedId, { body: reply.trim() });
      setReply("");
      detail.reload();
      list.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setReplying(false);
    }
  };

  const tickets = (list.data ?? []).slice().sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
  const current = hasSelection ? detail.data : null;

  return (
    <div className="web-stack">
      <div className="web-toolbar">
        <span className="web-toolbar__meta">{tickets.length} 个工单</span>
        <Button variant="primary" onClick={() => setCreateOpen(true)}>
          新建工单
        </Button>
      </div>

      {list.loading ? <Skeleton lines={4} /> : null}
      {list.error ? <ErrorState error={list.error} onRetry={() => void list.reload()} /> : null}
      {!list.loading && !list.error && tickets.length === 0 ? (
        <EmptyState title="还没有工单" description="遇到问题或有功能建议，可以直接新建一个工单。" />
      ) : null}

      <div className="web-split">
        <ul className="web-stack web-ticket-list">
          {tickets.map((ticket) => (
            <li key={ticket.id}>
              <button
                type="button"
                className={`web-ticket${ticket.id === selectedId ? " web-ticket--active" : ""}`}
                onClick={() => select(ticket.id)}
              >
                <span className="web-ticket__subject">
                  {ticket.subject}
                  <Badge tone={STATUS_TONE[ticket.status]}>{STATUS_LABEL[ticket.status]}</Badge>
                </span>
                <span className="web-muted">
                  {categoryLabel(ticket.category)} · {formatRelative(ticket.updatedAt)}
                </span>
              </button>
            </li>
          ))}
        </ul>

        <div className="web-stack web-ticket-detail">
          {!hasSelection ? (
            <EmptyState title="选择一个单" description="左侧列表点开工单可以查看完整对话。" />
          ) : null}
          {hasSelection && detail.loading ? <Skeleton lines={4} /> : null}
          {hasSelection && detail.error ? (
            <ErrorState error={detail.error} onRetry={() => detail.reload()} />
          ) : null}
          {current ? (
            <article className="web-card">
              <header className="web-card__header">
                <div>
                  <h2 className="web-card__title">
                    {current.subject}
                    <Badge tone={STATUS_TONE[current.status]}>{STATUS_LABEL[current.status]}</Badge>
                  </h2>
                  <p className="web-muted">
                    #{current.id} · {categoryLabel(current.category)} · 创建于{" "}
                    {formatDateTime(current.createdAt)}
                  </p>
                </div>
              </header>
              <p className="web-card__body web-card__body--pre">{current.body}</p>

              <h3 className="web-subtitle">对话记录</h3>
              {current.replies.length === 0 ? (
                <p className="web-muted">暂时还没有回复。</p>
              ) : (
                <ul className="web-stack web-replies">
                  {current.replies.map((item) => (
                    <li
                      key={item.id}
                      className={`web-reply${item.isAdmin ? " web-reply--admin" : ""}`}
                    >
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
                <Field label="回复" htmlFor="feedback-reply" required>
                  <TextArea
                    id="feedback-reply"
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
            </article>
          ) : null}
        </div>
      </div>

      <Modal
        open={createOpen}
        title="新建工单"
        onClose={() => setCreateOpen(false)}
        footer={
          <div className="web-inline web-inline--end">
            <Button variant="subtle" onClick={() => setCreateOpen(false)}>
              取消
            </Button>
            <Button variant="primary" loading={submitting} onClick={(event) => void submitCreate(event)}>
              提交
            </Button>
          </div>
        }
      >
        <form className="web-form" onSubmit={submitCreate}>
          {formError ? (
            <p className="web-field__error" role="alert">
              {formError}
            </p>
          ) : null}
          <Field label="分类" htmlFor="feedback-category" required>
            <Select
              id="feedback-category"
              value={category}
              onChange={(event) => setCategory(event.target.value as FeedbackCategory)}
            >
              {(Object.keys(CATEGORY_LABEL) as FeedbackCategory[]).map((key) => (
                <option key={key} value={key}>
                  {CATEGORY_LABEL[key]}
                </option>
              ))}
            </Select>
          </Field>
          <Field label="标题" htmlFor="feedback-subject" required>
            <TextInput
              id="feedback-subject"
              value={subject}
              onChange={(event) => setSubject(event.target.value)}
              required
            />
          </Field>
          <Field label="详细描述" htmlFor="feedback-body" required>
            <TextArea
              id="feedback-body"
              rows={5}
              value={body}
              onChange={(event) => setBody(event.target.value)}
              required
            />
          </Field>
        </form>
      </Modal>
    </div>
  );
}
