/**
 * 首管理员初始化页。
 *
 * `GET /setup/status`：`setupOpen === true` 时允许创建第一个管理员；
 * 关闭后只能看到「已完成初始化」。成功后 `POST /setup/admin` 直接返回会话。
 * 请求体为 `{token, email, password, displayName}`，token 来自服务端配置。
 */

import { useState, type FormEvent, type ReactNode } from "react";
import { Button, Field, LoadingState, TextInput } from "../components/ui";
import { friendlyError, getSetupStatus, setupAdmin } from "../lib/api";
import { navigate } from "../lib/router";
import { useSession } from "../lib/session";
import { useToast } from "../lib/toast";
import { useResource } from "../lib/useResource";

export function SetupPage(): ReactNode {
  const session = useSession();
  const toast = useToast();
  const status = useResource(() => getSetupStatus(), []);
  const [token, setToken] = useState("");
  const [email, setEmail] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const handleSubmit = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    setSubmitting(true);
    try {
      const view = await setupAdmin({
        token: token.trim(),
        email: email.trim(),
        displayName: displayName.trim(),
        password,
      });
      session.setSession(view);
      toast.success("初始化完成，已登录为管理员");
      navigate("/admin/users", { replace: true });
    } catch (cause) {
      setError(friendlyError(cause));
      status.reload();
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="web-auth">
      <div className="web-auth__card">
        <div className="web-auth__brand">
          <span className="web-sidebar__logo" aria-hidden="true">
            O
          </span>
          <h1 className="web-auth__title">初始化 OshiCal</h1>
          <p className="web-auth__subtitle">创建第一个管理员账号，用于管理目录、申请与公告。</p>
        </div>

        {status.loading ? <LoadingState label="正在检查初始化状态…" /> : null}

        {status.error ? (
          <p className="web-field__error" role="alert">
            {friendlyError(status.error)}
          </p>
        ) : null}

        {status.data && !status.data.setupOpen ? (
          <div className="web-form">
            <p className="web-form__notice" role="status">
              已完成初始化，请直接登录。
            </p>
            <a className="web-link" href="#/login">
              前往登录
            </a>
          </div>
        ) : null}

        {status.data?.setupOpen ? (
          <form className="web-form" onSubmit={handleSubmit}>
            {!status.data.tokenConfigured ? (
              <p className="web-form__notice" role="status">
                提示：服务端尚未配置初始化令牌，创建请求会因缺少配置而失败，请先在服务端补上该配置。
              </p>
            ) : null}
            {error ? (
              <p className="web-field__error" role="alert">
                {error}
              </p>
            ) : null}
            <Field
              label="初始化令牌"
              htmlFor="setup-token"
              required
              hint="服务端环境变量里配置的一次性令牌"
            >
              <TextInput
                id="setup-token"
                type="password"
                autoComplete="off"
                value={token}
                onChange={(event) => setToken(event.target.value)}
                required
              />
            </Field>
            <Field label="管理员邮箱" htmlFor="setup-email" required>
              <TextInput
                id="setup-email"
                type="email"
                autoComplete="email"
                value={email}
                onChange={(event) => setEmail(event.target.value)}
                required
              />
            </Field>
            <Field label="显示名称" htmlFor="setup-name" required>
              <TextInput
                id="setup-name"
                autoComplete="nickname"
                value={displayName}
                onChange={(event) => setDisplayName(event.target.value)}
                required
              />
            </Field>
            <Field label="口令" htmlFor="setup-password" required hint="至少 12 位">
              <TextInput
                id="setup-password"
                type="password"
                autoComplete="new-password"
                value={password}
                onChange={(event) => setPassword(event.target.value)}
                required
              />
            </Field>
            <Button type="submit" variant="primary" loading={submitting} className="web-btn--block">
              创建管理员
            </Button>
          </form>
        ) : null}

        {!status.loading && !status.error && !status.data ? (
          <p className="web-empty__desc">暂时拿不到初始化状态，请稍后刷新页面。</p>
        ) : null}
      </div>
    </div>
  );
}
