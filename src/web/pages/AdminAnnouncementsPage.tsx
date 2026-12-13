/**
 * 管理端 · 公告：新建/编辑草稿、发布、撤回、删除。
 */

import { useState, type FormEvent, type ReactNode } from "react";
import {
  Badge,
  Button,
  DataTable,
  ErrorState,
  Field,
  Modal,
  Skeleton,
  TextArea,
  TextInput,
  type Column,
} from "../components/ui";
import {
  adminCreateAnnouncement,
  adminDeleteAnnouncement,
  adminListAnnouncements,
  adminPublishAnnouncement,
  adminUpdateAnnouncement,
  adminWithdrawAnnouncement,
  friendlyError,
} from "../lib/api";
import { formatDateTime } from "../lib/format";
import { useResource } from "../lib/useResource";
import { useToast } from "../lib/toast";
import type { AnnouncementStatus, AnnouncementView } from "../lib/types";

const STATUS_LABEL: Record<AnnouncementStatus, string> = {
  draft: "草稿",
  published: "已发布",
  archived: "已归档",
};

const STATUS_TONE: Record<AnnouncementStatus, "ok" | "warn" | "danger" | "muted" | "info"> = {
  draft: "muted",
  published: "ok",
  archived: "warn",
};

export function AdminAnnouncementsPage(): ReactNode {
  const toast = useToast();
  const list = useResource<AnnouncementView[]>(() => adminListAnnouncements(), []);
  const [modalOpen, setModalOpen] = useState(false);
  const [editing, setEditing] = useState<AnnouncementView | null>(null);
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [pinned, setPinned] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [pending, setPending] = useState<number | null>(null);

  const openCreate = () => {
    setEditing(null);
    setTitle("");
    setBody("");
    setPinned(false);
    setFormError(null);
    setModalOpen(true);
  };

  const openEdit = (item: AnnouncementView) => {
    setEditing(item);
    setTitle(item.title);
    setBody(item.body);
    setPinned(item.pinned);
    setFormError(null);
    setModalOpen(true);
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setFormError(null);
    setSubmitting(true);
    try {
      if (editing) {
        await adminUpdateAnnouncement(editing.id, {
          title: title.trim(),
          body: body.trim(),
          pinned,
        });
        toast.success("公告已更新");
      } else {
        // 新建一律落为草稿（后端决定 status），要上架得再点「发布」。
        await adminCreateAnnouncement({
          title: title.trim(),
          body: body.trim(),
          pinned,
        });
        toast.success("公告草稿已创建");
      }
      setModalOpen(false);
      await list.reload();
    } catch (cause) {
      setFormError(friendlyError(cause));
    } finally {
      setSubmitting(false);
    }
  };

  const run = async (action: () => Promise<unknown>, done: string, id: number) => {
    setPending(id);
    try {
      await action();
      toast.success(done);
      await list.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setPending(null);
    }
  };

  const columns: Array<Column<AnnouncementView>> = [
    {
      key: "title",
      header: "标题",
      render: (item) => (
        <div>
          <div className="web-inline">
            {item.pinned ? <Badge tone="info">置顶</Badge> : null}
            <strong>{item.title}</strong>
            <Badge tone={STATUS_TONE[item.status]}>{STATUS_LABEL[item.status]}</Badge>
          </div>
          <p className="web-muted web-clamp">{item.body}</p>
        </div>
      ),
    },
    {
      key: "published",
      header: "发布时间",
      render: (item) => (item.publishedAt ? formatDateTime(item.publishedAt) : "-"),
      width: "170px",
    },
    {
      key: "updated",
      header: "更新时间",
      render: (item) => formatDateTime(item.updatedAt),
      width: "170px",
    },
    {
      key: "actions",
      header: "",
      align: "right",
      width: "280px",
      render: (item) => (
        <div className="web-inline web-inline--end">
          <Button size="sm" variant="subtle" onClick={() => openEdit(item)}>
            编辑
          </Button>
          {item.status === "published" ? (
            <Button
              size="sm"
              variant="subtle"
              loading={pending === item.id}
              onClick={() => void run(() => adminWithdrawAnnouncement(item.id), "已撤回", item.id)}
            >
              撤回
            </Button>
          ) : (
            <Button
              size="sm"
              variant="primary"
              loading={pending === item.id}
              onClick={() => void run(() => adminPublishAnnouncement(item.id), "已发布", item.id)}
            >
              发布
            </Button>
          )}
          <Button
            size="sm"
            variant="danger"
            loading={pending === item.id}
            onClick={() => void run(() => adminDeleteAnnouncement(item.id), "已删除", item.id)}
          >
            删除
          </Button>
        </div>
      ),
    },
  ];

  const rows = (list.data ?? [])
    .slice()
    .sort((a, b) => b.createdAt.localeCompare(a.createdAt));

  return (
    <div className="web-stack">
      <div className="web-toolbar">
        <span className="web-toolbar__meta">{rows.length} 条公告</span>
        <Button variant="primary" onClick={openCreate}>
          新建公告
        </Button>
      </div>

      {list.loading ? <Skeleton lines={5} /> : null}
      {list.error ? <ErrorState error={list.error} onRetry={() => void list.reload()} /> : null}
      {!list.loading && !list.error ? (
        <DataTable columns={columns} rows={rows} rowKey={(item) => item.id} />
      ) : null}

      <Modal
        open={modalOpen}
        title={editing ? "编辑公告" : "新建公告"}
        onClose={() => setModalOpen(false)}
        footer={
          <div className="web-inline web-inline--end">
            <Button variant="subtle" onClick={() => setModalOpen(false)}>
              取消
            </Button>
            <Button variant="primary" loading={submitting} onClick={(event) => void submit(event)}>
              保存
            </Button>
          </div>
        }
      >
        <form className="web-form" onSubmit={submit}>
          {formError ? (
            <p className="web-field__error" role="alert">
              {formError}
            </p>
          ) : null}
          <Field label="标题" htmlFor="announcement-title" required>
            <TextInput
              id="announcement-title"
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              required
            />
          </Field>
          <Field label="正文" htmlFor="announcement-body" required>
            <TextArea
              id="announcement-body"
              rows={8}
              value={body}
              onChange={(event) => setBody(event.target.value)}
              required
            />
          </Field>
          <label className="web-check">
            <input
              type="checkbox"
              className="web-check__input"
              checked={pinned}
              onChange={(event) => setPinned(event.target.checked)}
            />
            <span className="web-check__label">置顶</span>
          </label>
          <p className="web-field__hint">新建后为草稿状态，需在列表里点「发布」才会对用户可见。</p>
        </form>
      </Modal>
    </div>
  );
}
