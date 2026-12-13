/**
 * 管理端 · AI 与集成：AI 凭据维护（新增/编辑/启用/默认/测试/删除）与 B 站账号扫码登录。
 */

import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import {
  Badge,
  Button,
  DataTable,
  EmptyState,
  ErrorState,
  Field,
  Modal,
  Skeleton,
  TextInput,
  type Column,
} from "../components/ui";
import {
  adminCreateAiCredential,
  adminCreateBilibiliQr,
  adminDeleteAiCredential,
  adminGetBilibiliStatus,
  adminListAiCredentials,
  adminLogoutBilibili,
  adminPollBilibiliQr,
  adminTestAiCredential,
  adminUpdateAiCredential,
  friendlyError,
} from "../lib/api";
import { formatDateTime } from "../lib/format";
import { useResource } from "../lib/useResource";
import { useToast } from "../lib/toast";
import type {
  AiCredentialView,
  BilibiliStatusView,
  BilibiliQrSessionView,
} from "../lib/types";

interface FormState {
  name: string;
  provider: string;
  baseUrl: string;
  model: string;
  apiKey: string;
  enabled: boolean;
  isDefault: boolean;
}

const EMPTY_FORM: FormState = {
  name: "",
  provider: "openai",
  baseUrl: "https://api.openai.com/v1",
  model: "",
  apiKey: "",
  enabled: true,
  isDefault: false,
};

export function AdminAiPage(): ReactNode {
  const toast = useToast();
  const credentials = useResource<AiCredentialView[]>(() => adminListAiCredentials(), []);
  const bilibili = useResource<BilibiliStatusView>(() => adminGetBilibiliStatus(), []);

  const [modalOpen, setModalOpen] = useState(false);
  const [editing, setEditing] = useState<AiCredentialView | null>(null);
  const [form, setForm] = useState<FormState>(EMPTY_FORM);
  const [formError, setFormError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [pending, setPending] = useState<number | null>(null);
  const [qr, setQr] = useState<BilibiliQrSessionView | null>(null);
  const [qrStatus, setQrStatus] = useState<string>("");
  const [qrBusy, setQrBusy] = useState(false);

  const openCreate = () => {
    setEditing(null);
    setForm(EMPTY_FORM);
    setFormError(null);
    setModalOpen(true);
  };

  const openEdit = (item: AiCredentialView) => {
    setEditing(item);
    setForm({
      name: item.name,
      provider: item.provider,
      baseUrl: item.baseUrl,
      model: item.model,
      apiKey: "",
      enabled: item.enabled,
      isDefault: item.isDefault,
    });
    setFormError(null);
    setModalOpen(true);
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setFormError(null);
    setSubmitting(true);
    try {
      if (editing) {
        await adminUpdateAiCredential(editing.id, {
          name: form.name.trim(),
          provider: form.provider.trim(),
          baseUrl: form.baseUrl.trim(),
          model: form.model.trim(),
          enabled: form.enabled,
          isDefault: form.isDefault,
          ...(form.apiKey.trim() ? { apiKey: form.apiKey.trim() } : {}),
        });
        toast.success("凭据已更新");
      } else {
        await adminCreateAiCredential({
          name: form.name.trim(),
          provider: form.provider.trim(),
          baseUrl: form.baseUrl.trim(),
          model: form.model.trim(),
          apiKey: form.apiKey.trim(),
          enabled: form.enabled,
          isDefault: form.isDefault,
        });
        toast.success("凭据已新增");
      }
      setModalOpen(false);
      await credentials.reload();
    } catch (cause) {
      setFormError(friendlyError(cause));
    } finally {
      setSubmitting(false);
    }
  };

  const test = async (item: AiCredentialView) => {
    setPending(item.id);
    try {
      const result = await adminTestAiCredential(item.id);
      if (result.ok) toast.success(result.message || "连通正常");
      else toast.error(result.message || "连通失败");
      await credentials.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setPending(null);
    }
  };

  const remove = async (item: AiCredentialView) => {
    setPending(item.id);
    try {
      await adminDeleteAiCredential(item.id);
      toast.success("凭据已删除");
      await credentials.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setPending(null);
    }
  };

  const startQr = async () => {
    setQrBusy(true);
    try {
      const session = await adminCreateBilibiliQr();
      setQr(session);
      setQrStatus("等待扫码");
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setQrBusy(false);
    }
  };

  // 用 ref 持有 reload，避免把 resource 对象放进依赖导致定时器被反复重建
  const reloadBilibiliRef = useRef<() => void>(() => undefined);
  reloadBilibiliRef.current = () => bilibili.reload();

  // 有二维码时每 3 秒轮询一次扫码状态
  useEffect(() => {
    if (!qr) return;
    let cancelled = false;
    const timer = window.setInterval(() => {
      adminPollBilibiliQr(qr.qrcodeKey)
        .then((result) => {
          if (cancelled) return;
          setQrStatus(result.message || result.status);
          if (result.status === "confirmed" || result.status === "success") {
            setQr(null);
            reloadBilibiliRef.current();
          }
        })
        .catch(() => {
          if (!cancelled) setQrStatus("轮询失败，可重试");
        });
    }, 3000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [qr]);

  const logoutBilibili = async () => {
    try {
      await adminLogoutBilibili();
      toast.success("已退出 B 站账号");
      bilibili.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    }
  };

  const columns: Array<Column<AiCredentialView>> = [
    {
      key: "name",
      header: "名称",
      render: (item) => (
        <div>
          <div className="web-inline">
            <strong>{item.name}</strong>
            {item.isDefault ? <Badge tone="info">默认</Badge> : null}
            {item.enabled ? <Badge tone="ok">启用</Badge> : <Badge tone="muted">停用</Badge>}
            {item.lastTestStatus ? (
              <Badge tone={item.lastTestStatus === "ok" ? "ok" : "danger"}>
                {item.lastTestStatus}
              </Badge>
            ) : null}
          </div>
          <div className="web-muted">
            {item.provider} · {item.baseUrl} · {item.model}
          </div>
          <div className="web-muted web-mono">{item.apiKeyMasked}</div>
        </div>
      ),
    },
    {
      key: "tested",
      header: "最近测试",
      render: (item) =>
        item.lastTestAt ? (
          <div>
            <div>{formatDateTime(item.lastTestAt)}</div>
            {item.lastError ? <div className="web-muted web-clamp">{item.lastError}</div> : null}
          </div>
        ) : (
          "-"
        ),
    },
    {
      key: "actions",
      header: "",
      align: "right",
      width: "260px",
      render: (item) => (
        <div className="web-inline web-inline--end">
          <Button size="sm" variant="subtle" loading={pending === item.id} onClick={() => void test(item)}>
            测试
          </Button>
          <Button size="sm" variant="subtle" onClick={() => openEdit(item)}>
            编辑
          </Button>
          <Button size="sm" variant="danger" loading={pending === item.id} onClick={() => void remove(item)}>
            删除
          </Button>
        </div>
      ),
    },
  ];

  return (
    <div className="web-stack">
      <section className="web-card">
        <header className="web-card__header">
          <div>
            <h2 className="web-card__title">AI 凭据</h2>
            <p className="web-muted">用于动态解析与日程识别；API Key 只显示掩码。</p>
          </div>
          <Button variant="primary" onClick={openCreate}>
            新增凭据
          </Button>
        </header>
        {credentials.loading ? <Skeleton lines={4} /> : null}
        {credentials.error ? (
          <ErrorState error={credentials.error} onRetry={() => void credentials.reload()} />
        ) : null}
        {!credentials.loading && !credentials.error ? (
          (credentials.data ?? []).length === 0 ? (
            <EmptyState title="还没有 AI 凭据" description="添加一个 OpenAI 兼容凭据后即可启用 AI 能力。" />
          ) : (
            <DataTable
              columns={columns}
              rows={credentials.data ?? []}
              rowKey={(item) => item.id}
            />
          )
        ) : null}
      </section>

      <section className="web-card">
        <header className="web-card__header">
          <div>
            <h2 className="web-card__title">B 站账号</h2>
            <p className="web-muted">
              {bilibili.data
                ? bilibili.data.configured
                  ? `已登录${bilibili.data.accountName ? `：${bilibili.data.accountName}` : ""}${
                      bilibili.data.updatedAt ? `（${formatDateTime(bilibili.data.updatedAt)}）` : ""
                    }`
                  : "未登录"
                : "读取中…"}
            </p>
          </div>
          <div className="web-inline">
            <Button variant="primary" loading={qrBusy} onClick={() => void startQr()}>
              扫码登录
            </Button>
            <Button variant="subtle" onClick={() => void logoutBilibili()}>
              退出登录
            </Button>
          </div>
        </header>
        {bilibili.error ? (
          <ErrorState error={bilibili.error} onRetry={() => void bilibili.reload()} />
        ) : null}
        {qr ? (
          <div className="web-stack">
            <p className="web-muted">用 B 站手机客户端扫描以下链接对应的二维码：</p>
            <p className="web-mono web-break">{qr.url}</p>
            <p className="web-muted">状态：{qrStatus || "等待扫码"} · 过期时间 {formatDateTime(qr.expiresAt)}</p>
            <div className="web-inline">
              <Button
                size="sm"
                variant="subtle"
                onClick={() =>
                  void adminPollBilibiliQr(qr.qrcodeKey)
                    .then((result) => setQrStatus(result.message || result.status))
                    .catch((cause: unknown) => toast.error(friendlyError(cause)))
                }
              >
                立即刷新状态
              </Button>
              <Button size="sm" variant="subtle" onClick={() => setQr(null)}>
                取消
              </Button>
            </div>
          </div>
        ) : null}
      </section>

      <Modal
        open={modalOpen}
        title={editing ? "编辑凭据" : "新增凭据"}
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
          <Field label="名称" htmlFor="ai-name" required>
            <TextInput
              id="ai-name"
              value={form.name}
              onChange={(event) => setForm({ ...form, name: event.target.value })}
              required
            />
          </Field>
          <Field label="Provider" htmlFor="ai-provider" required>
            <TextInput
              id="ai-provider"
              value={form.provider}
              onChange={(event) => setForm({ ...form, provider: event.target.value })}
              required
            />
          </Field>
          <Field label="Base URL" htmlFor="ai-base" required>
            <TextInput
              id="ai-base"
              value={form.baseUrl}
              onChange={(event) => setForm({ ...form, baseUrl: event.target.value })}
              required
            />
          </Field>
          <Field label="模型" htmlFor="ai-model" required>
            <TextInput
              id="ai-model"
              value={form.model}
              onChange={(event) => setForm({ ...form, model: event.target.value })}
              required
            />
          </Field>
          <Field
            label="API Key"
            htmlFor="ai-key"
            required={!editing}
            hint={editing ? "留空表示不修改" : undefined}
          >
            <TextInput
              id="ai-key"
              type="password"
              autoComplete="off"
              value={form.apiKey}
              onChange={(event) => setForm({ ...form, apiKey: event.target.value })}
              required={!editing}
            />
          </Field>
          <label className="web-check">
            <input
              type="checkbox"
              className="web-check__input"
              checked={form.enabled}
              onChange={(event) => setForm({ ...form, enabled: event.target.checked })}
            />
            <span className="web-check__label">启用</span>
          </label>
          <label className="web-check">
            <input
              type="checkbox"
              className="web-check__input"
              checked={form.isDefault}
              onChange={(event) => setForm({ ...form, isDefault: event.target.checked })}
            />
            <span className="web-check__label">设为默认凭据</span>
          </label>
        </form>
      </Modal>
    </div>
  );
}
