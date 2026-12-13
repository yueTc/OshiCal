/**
 * 主播申请页：提交申请表、查看申请列表、补充资料、撤回申请。
 */

import { useState, type FormEvent, type ReactNode } from "react";
import {
  Badge,
  Button,
  EmptyState,
  ErrorState,
  Field,
  Modal,
  Skeleton,
  TextArea,
  TextInput,
} from "../components/ui";
import {
  cancelApplication,
  createApplication,
  friendlyError,
  listApplications,
  supplementApplication,
} from "../lib/api";
import { formatDateTime } from "../lib/format";
import { useResource } from "../lib/useResource";
import { useToast } from "../lib/toast";
import type { ApplicationStatus, ApplicationView } from "../lib/types";

const STATUS_LABEL: Record<ApplicationStatus, string> = {
  pending: "待审核",
  need_info: "需补充资料",
  approved: "已通过",
  rejected: "未通过",
  cancelled: "已撤回",
};

const STATUS_TONE: Record<ApplicationStatus, "ok" | "warn" | "danger" | "muted" | "info"> = {
  pending: "warn",
  need_info: "info",
  approved: "ok",
  rejected: "danger",
  cancelled: "muted",
};

interface FormState {
  requestedMid: string;
  requestedName: string;
  reason: string;
  requestedAvatarUrl: string;
  sourceUrl: string;
}

const EMPTY_FORM: FormState = {
  requestedMid: "",
  requestedName: "",
  reason: "",
  requestedAvatarUrl: "",
  sourceUrl: "",
};

export function ApplicationsPage(): ReactNode {
  const toast = useToast();
  const list = useResource<ApplicationView[]>(() => listApplications(), []);
  const [createOpen, setCreateOpen] = useState(false);
  const [form, setForm] = useState<FormState>(EMPTY_FORM);
  const [formError, setFormError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [supplementing, setSupplementing] = useState<ApplicationView | null>(null);
  const [supplementBody, setSupplementBody] = useState("");
  const [supplementSource, setSupplementSource] = useState("");
  const [pendingAction, setPendingAction] = useState<number | null>(null);

  const openCreate = () => {
    setForm(EMPTY_FORM);
    setFormError(null);
    setCreateOpen(true);
  };

  const submitCreate = async (event: FormEvent) => {
    event.preventDefault();
    setFormError(null);
    const requestedMid = form.requestedMid.trim();
    if (!/^[0-9]+$/.test(requestedMid)) {
      setFormError("请填写数字 UID");
      return;
    }
    setSubmitting(true);
    try {
      await createApplication({
        requestedMid,
        requestedName: form.requestedName.trim(),
        reason: form.reason.trim(),
        requestedAvatarUrl: form.requestedAvatarUrl.trim() || null,
        sourceUrl: form.sourceUrl.trim() || null,
      });
      toast.success("申请已提交");
      setCreateOpen(false);
      await list.reload();
    } catch (cause) {
      setFormError(friendlyError(cause));
    } finally {
      setSubmitting(false);
    }
  };

  const submitSupplement = async (event: FormEvent) => {
    event.preventDefault();
    if (!supplementing) return;
    setFormError(null);
    setSubmitting(true);
    try {
      await supplementApplication(supplementing.id, {
        reason: supplementBody.trim(),
        sourceUrl: supplementSource.trim() || null,
      });
      toast.success("补充说明已提交");
      setSupplementing(null);
      setSupplementBody("");
      setSupplementSource("");
      await list.reload();
    } catch (cause) {
      setFormError(friendlyError(cause));
    } finally {
      setSubmitting(false);
    }
  };

  const cancel = async (application: ApplicationView) => {
    setPendingAction(application.id);
    try {
      await cancelApplication(application.id);
      toast.success("申请已撤回");
      await list.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setPendingAction(null);
    }
  };

  return (
    <div className="web-stack">
      <div className="web-toolbar">
        <span className="web-toolbar__meta">提交后由管理员审核，通过即可获得该主播的日程写入授权</span>
        <Button variant="primary" onClick={openCreate}>
          提交申请
        </Button>
      </div>

      {list.loading ? <Skeleton lines={5} /> : null}
      {list.error ? <ErrorState error={list.error} onRetry={() => void list.reload()} /> : null}
      {!list.loading && !list.error && (list.data ?? []).length === 0 ? (
        <EmptyState
          title="还没有申请记录"
          description="如果你想维护某位主播的日程，先提交一份主播申请。"
        />
      ) : null}

      <div className="web-stack">
        {(list.data ?? []).map((item) => {
          const canSupplement = item.status === "need_info";
          const canCancel = item.status === "pending" || item.status === "need_info";
          return (
            <article key={item.id} className="web-card">
              <header className="web-card__header">
                <div>
                  <h2 className="web-card__title">
                    {item.requestedName}
                    <Badge tone={STATUS_TONE[item.status]}>{STATUS_LABEL[item.status]}</Badge>
                  </h2>
                  <p className="web-muted">
                    UID {item.requestedMid} · 提交于 {formatDateTime(item.createdAt)}
                  </p>
                </div>
                <div className="web-inline">
                  {canSupplement ? (
                    <Button
                      size="sm"
                      variant="subtle"
                      onClick={() => {
                        setSupplementing(item);
                        setSupplementBody("");
                        setFormError(null);
                      }}
                    >
                      补充资料
                    </Button>
                  ) : null}
                  {canCancel ? (
                    <Button
                      size="sm"
                      variant="danger"
                      loading={pendingAction === item.id}
                      onClick={() => void cancel(item)}
                    >
                      撤回
                    </Button>
                  ) : null}
                </div>
              </header>
              <p className="web-card__body">{item.reason}</p>
              {item.sourceUrl ? (
                <a className="web-link" href={item.sourceUrl} target="_blank" rel="noreferrer">
                  参考链接
                </a>
              ) : null}
              {item.reviewMessage ? (
                <p className="web-card__note">
                  审核意见：{item.reviewMessage}
                  {item.reviewedAt ? `（${formatDateTime(item.reviewedAt)}）` : ""}
                </p>
              ) : null}
            </article>
          );
        })}
      </div>

      <Modal
        open={createOpen}
        title="提交主播申请"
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
          <Field label="主播 UID" htmlFor="application-mid" required hint="B 站数字 UID">
            <TextInput
              id="application-mid"
              inputMode="numeric"
              value={form.requestedMid}
              onChange={(event) => setForm({ ...form, requestedMid: event.target.value })}
              required
            />
          </Field>
          <Field label="主播名称" htmlFor="application-name" required>
            <TextInput
              id="application-name"
              value={form.requestedName}
              onChange={(event) => setForm({ ...form, requestedName: event.target.value })}
              required
            />
          </Field>
          <Field label="申请理由" htmlFor="application-reason" required hint="说明你与该主播的关系或信息来源">
            <TextArea
              id="application-reason"
              rows={4}
              value={form.reason}
              onChange={(event) => setForm({ ...form, reason: event.target.value })}
              required
            />
          </Field>
          <Field label="头像链接" htmlFor="application-avatar" hint="可留空">
            <TextInput
              id="application-avatar"
              value={form.requestedAvatarUrl}
              onChange={(event) => setForm({ ...form, requestedAvatarUrl: event.target.value })}
            />
          </Field>
          <Field label="来源链接" htmlFor="application-source" hint="空间页或动态链接，可留空">
            <TextInput
              id="application-source"
              value={form.sourceUrl}
              onChange={(event) => setForm({ ...form, sourceUrl: event.target.value })}
            />
          </Field>
        </form>
      </Modal>

      <Modal
        open={supplementing !== null}
        title="补充说明"
        onClose={() => setSupplementing(null)}
        footer={
          <div className="web-inline web-inline--end">
            <Button variant="subtle" onClick={() => setSupplementing(null)}>
              取消
            </Button>
            <Button variant="primary" loading={submitting} onClick={(event) => void submitSupplement(event)}>
              提交补充
            </Button>
          </div>
        }
      >
        <form className="web-form" onSubmit={submitSupplement}>
          {formError ? (
            <p className="web-field__error" role="alert">
              {formError}
            </p>
          ) : null}
          <Field label="补充说明" htmlFor="application-supplement" required hint="管理员会看到这段说明">
            <TextArea
              id="application-supplement"
              rows={5}
              value={supplementBody}
              onChange={(event) => setSupplementBody(event.target.value)}
              required
            />
          </Field>
          <Field label="来源链接" htmlFor="application-supplement-source" hint="可留空">
            <TextInput
              id="application-supplement-source"
              value={supplementSource}
              onChange={(event) => setSupplementSource(event.target.value)}
            />
          </Field>
        </form>
      </Modal>
    </div>
  );
}
