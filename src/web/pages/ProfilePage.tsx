/**
 * 个人资料页：改名、改口令、会话列表与撤销、设备列表与撤销、退出登录。
 */

import { useState, type FormEvent, type ReactNode } from "react";
import {
  Badge,
  Button,
  DataTable,
  EmptyState,
  ErrorState,
  Field,
  Skeleton,
  TextInput,
  type Column,
} from "../components/ui";
import {
  changePassword,
  friendlyError,
  listDevices,
  listSessions,
  revokeDevice,
  revokeSession,
  updateProfile,
} from "../lib/api";
import { formatDateTime, formatRelative } from "../lib/format";
import { useResource } from "../lib/useResource";
import { ACCENT_PRESETS, THEME_MODES, useTheme } from "../lib/theme";
import { useSession } from "../lib/session";
import { useToast } from "../lib/toast";
import type { WebDeviceView, WebSessionView } from "../lib/types";

export function ProfilePage(): ReactNode {
  const session = useSession();
  const toast = useToast();
  const { theme, resolved, setMode, setAccent, setCustomAccent } = useTheme();

  const [displayName, setDisplayName] = useState<string | null>(null);
  const [savingName, setSavingName] = useState(false);
  const [currentPassword, setCurrentPassword] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [savingPassword, setSavingPassword] = useState(false);
  const [passwordError, setPasswordError] = useState<string | null>(null);
  const [pendingSession, setPendingSession] = useState<number | null>(null);
  const [pendingDevice, setPendingDevice] = useState<string | null>(null);

  const sessions = useResource<WebSessionView[]>(() => listSessions(), []);
  const devices = useResource<WebDeviceView[]>(() => listDevices(), []);

  const user = session.user;
  const nameValue = displayName ?? user?.displayName ?? "";

  const saveName = async (event: FormEvent) => {
    event.preventDefault();
    setSavingName(true);
    try {
      const updated = await updateProfile({ displayName: nameValue.trim() });
      session.patchSession({ user: updated });
      setDisplayName(null);
      toast.success("昵称已更新");
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setSavingName(false);
    }
  };

  const savePassword = async (event: FormEvent) => {
    event.preventDefault();
    setPasswordError(null);
    if (newPassword !== confirmPassword) {
      setPasswordError("两次输入的新口令不一致");
      return;
    }
    setSavingPassword(true);
    try {
      await changePassword({ currentPassword, newPassword });
      setCurrentPassword("");
      setNewPassword("");
      setConfirmPassword("");
      toast.success("口令已修改");
      sessions.reload();
    } catch (cause) {
      setPasswordError(friendlyError(cause));
    } finally {
      setSavingPassword(false);
    }
  };

  const killSession = async (item: WebSessionView) => {
    setPendingSession(item.sessionId);
    try {
      await revokeSession(item.sessionId);
      sessions.setData((sessions.data ?? []).filter((entry) => entry.sessionId !== item.sessionId));
      toast.success("会话已撤销");
      if (item.sessionId === session.session?.sessionId) {
        await session.signOut();
      }
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setPendingSession(null);
    }
  };

  const killDevice = async (item: WebDeviceView) => {
    setPendingDevice(item.deviceId);
    try {
      await revokeDevice(item.deviceId);
      devices.setData((devices.data ?? []).filter((entry) => entry.deviceId !== item.deviceId));
      toast.success("设备已撤销");
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setPendingDevice(null);
    }
  };

  const sessionColumns: Array<Column<WebSessionView>> = [
    {
      key: "session",
      header: "会话",
      render: (item) => (
        <div className="web-inline">
          <span className="web-mono">#{item.sessionId}</span>
          {item.sessionId === session.session?.sessionId ? <Badge tone="ok">当前</Badge> : null}
        </div>
      ),
    },
    {
      key: "expires",
      header: "到期时间",
      render: (item) => formatDateTime(item.expiresAt),
    },
    {
      key: "actions",
      header: "",
      align: "right",
      render: (item) => (
        <Button
          size="sm"
          variant="danger"
          loading={pendingSession === item.sessionId}
          onClick={() => void killSession(item)}
        >
          撤销
        </Button>
      ),
    },
  ];

  const deviceColumns: Array<Column<WebDeviceView>> = [
    { key: "name", header: "设备", render: (item) => item.name || item.deviceId },
    { key: "platform", header: "平台", render: (item) => item.platform || "-" },
    {
      key: "seen",
      header: "最近活跃",
      render: (item) => (item.lastSeenAt ? formatRelative(item.lastSeenAt) : "-"),
    },
    {
      key: "actions",
      header: "",
      align: "right",
      render: (item) => (
        <Button
          size="sm"
          variant="danger"
          loading={pendingDevice === item.deviceId}
          onClick={() => void killDevice(item)}
        >
          撤销
        </Button>
      ),
    },
  ];

  return (
    <div className="web-stack">
      <section className="web-card">
        <header className="web-card__header">
          <div>
            <h2 className="web-card__title">账号信息</h2>
            <div className="web-inline web-muted">
              <span>{user?.email ?? "-"}</span>
              {session.isAdmin ? <Badge tone="info">管理员</Badge> : null}
              {user?.emailVerifiedAt ? (
                <Badge tone="ok">邮箱已验证</Badge>
              ) : (
                <Badge tone="warn">邮箱未验证</Badge>
              )}
            </div>
          </div>
          <Button variant="subtle" onClick={() => void session.signOut()}>
            退出登录
          </Button>
        </header>
        <form className="web-form" onSubmit={saveName}>
          <Field label="昵称" htmlFor="profile-name" required hint="2-32 个字符">
            <TextInput
              id="profile-name"
              value={nameValue}
              onChange={(event) => setDisplayName(event.target.value)}
              required
            />
          </Field>
          <div className="web-inline web-inline--end">
            <Button variant="primary" loading={savingName} onClick={(event) => void saveName(event)}>
              保存昵称
            </Button>
          </div>
        </form>
      </section>

      <section className="web-card">
        <header className="web-card__header">
          <div>
            <h2 className="web-card__title">外观</h2>
            <p className="web-muted">只保存在这台设备上，不影响账号数据。</p>
          </div>
          <Button
            variant="subtle"
            size="sm"
            onClick={() => {
              setMode("system");
              setAccent("sakura");
            }}
          >
            恢复默认
          </Button>
        </header>
        <div className="web-form">
          <div className="web-theme-row">
            <span className="web-muted">深浅</span>
            <div className="web-segmented" role="group" aria-label="深浅模式">
              {THEME_MODES.map((item) => {
                const active = theme.mode === item.key;
                return (
                  <button
                    key={item.key}
                    type="button"
                    className={`web-segmented__item${active ? " is-active" : ""}`}
                    aria-pressed={active}
                    onClick={() => setMode(item.key)}
                  >
                    {item.label}
                  </button>
                );
              })}
            </div>
            <span className="web-muted">当前：{resolved === "dark" ? "深色" : "浅色"}</span>
          </div>

          <div className="web-theme-row">
            <span className="web-muted">主色</span>
            <div className="web-swatches" role="group" aria-label="主色预设">
              {ACCENT_PRESETS.map((preset) => {
                const active = theme.accent === preset.key;
                return (
                  <button
                    key={preset.key}
                    type="button"
                    title={preset.label}
                    aria-label={preset.label}
                    aria-pressed={active}
                    className={`web-swatch${active ? " is-active" : ""}`}
                    style={{ background: preset.swatch }}
                    onClick={() => setAccent(preset.key)}
                  />
                );
              })}
              <button
                type="button"
                title="自定义主色"
                aria-label="自定义主色"
                aria-pressed={theme.accent === "custom"}
                className={`web-swatch web-swatch--custom${theme.accent === "custom" ? " is-active" : ""}`}
                onClick={() => setAccent("custom")}
              />
              <input
                type="color"
                className="web-color"
                aria-label="选择自定义主色"
                value={theme.accent === "custom" ? theme.customAccent : "#e94f88"}
                onChange={(event) => setCustomAccent(event.target.value)}
              />
            </div>
          </div>
        </div>
      </section>

      <section className="web-card">
        <header className="web-card__header">
          <h2 className="web-card__title">修改口令</h2>
        </header>
        <form className="web-form" onSubmit={savePassword}>
          {passwordError ? (
            <p className="web-field__error" role="alert">
              {passwordError}
            </p>
          ) : null}
          <Field label="当前口令" htmlFor="profile-current" required>
            <TextInput
              id="profile-current"
              type="password"
              autoComplete="current-password"
              value={currentPassword}
              onChange={(event) => setCurrentPassword(event.target.value)}
              required
            />
          </Field>
          <Field label="新口令" htmlFor="profile-new" required hint="12-128 个字符">
            <TextInput
              id="profile-new"
              type="password"
              autoComplete="new-password"
              value={newPassword}
              onChange={(event) => setNewPassword(event.target.value)}
              required
            />
          </Field>
          <Field label="确认新口令" htmlFor="profile-confirm" required>
            <TextInput
              id="profile-confirm"
              type="password"
              autoComplete="new-password"
              value={confirmPassword}
              onChange={(event) => setConfirmPassword(event.target.value)}
              required
            />
          </Field>
          <div className="web-inline web-inline--end">
            <Button variant="primary" loading={savingPassword} onClick={(event) => void savePassword(event)}>
              修改口令
            </Button>
          </div>
        </form>
      </section>

      <section className="web-card">
        <header className="web-card__header">
          <h2 className="web-card__title">登录会话</h2>
          <Button size="sm" variant="subtle" onClick={() => sessions.reload()}>
            刷新
          </Button>
        </header>
        {sessions.loading ? <Skeleton lines={3} /> : null}
        {sessions.error ? (
          <ErrorState error={sessions.error} onRetry={() => sessions.reload()} />
        ) : null}
        {!sessions.loading && !sessions.error ? (
          (sessions.data ?? []).length === 0 ? (
            <EmptyState title="没有其他会话" />
          ) : (
            <DataTable
              columns={sessionColumns}
              rows={sessions.data ?? []}
              rowKey={(item) => item.sessionId}
            />
          )
        ) : null}
      </section>

      <section className="web-card">
        <header className="web-card__header">
          <h2 className="web-card__title">设备</h2>
          <Button size="sm" variant="subtle" onClick={() => devices.reload()}>
            刷新
          </Button>
        </header>
        {devices.loading ? <Skeleton lines={3} /> : null}
        {devices.error ? <ErrorState error={devices.error} onRetry={() => devices.reload()} /> : null}
        {!devices.loading && !devices.error ? (
          (devices.data ?? []).length === 0 ? (
            <EmptyState title="没有已登记设备" description="浏览器首次访问时会自动登记设备。" />
          ) : (
            <DataTable
              columns={deviceColumns}
              rows={devices.data ?? []}
              rowKey={(item) => item.deviceId}
            />
          )
        ) : null}
      </section>
    </div>
  );
}
