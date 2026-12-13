/**
 * 登录页。
 *
 * - 口令登录：`POST /login` → `WebSessionView` → 写入会话（含 csrfToken）；
 * - 忘记口令：`POST /password/forgot` 发码 → `POST /password/reset` 改口令 → 回登录；
 * - `GET /auth-config` 决定是否渲染 Turnstile、是否开放注册、口令长度提示。
 */

import { useState, type FormEvent, type ReactNode } from "react";
import { Turnstile } from "../components/Turnstile";
import { Button, Field, TextInput } from "../components/ui";
import { friendlyError, getAuthConfig, login, requestPasswordReset, resetPassword } from "../lib/api";
import { navigate } from "../lib/router";
import { useSession } from "../lib/session";
import { useToast } from "../lib/toast";
import { useResource } from "../lib/useResource";

type Mode = "login" | "reset-request" | "reset-complete";

export function LoginPage(): ReactNode {
  const session = useSession();
  const toast = useToast();
  const config = useResource(() => getAuthConfig(), []);
  const [mode, setMode] = useState<Mode>("login");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [captchaToken, setCaptchaToken] = useState<string | null>(null);
  const [captchaKey, setCaptchaKey] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const authConfig = config.data;
  const useCaptcha = authConfig?.captchaProvider === "turnstile" && Boolean(authConfig.captchaSiteKey);

  const resetCaptcha = () => {
    setCaptchaToken(null);
    setCaptchaKey((value) => value + 1);
  };

  const handleLogin = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    setSubmitting(true);
    try {
      const view = await login({ email: email.trim(), password, captchaToken: captchaToken ?? undefined });
      session.setSession(view);
      toast.success("登录成功");
      navigate("/schedules", { replace: true });
    } catch (cause) {
      setError(friendlyError(cause));
      resetCaptcha();
    } finally {
      setSubmitting(false);
    }
  };

  const handleSendCode = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    setNotice(null);
    setSubmitting(true);
    try {
      const result = await requestPasswordReset({
        email: email.trim(),
        captchaToken: captchaToken ?? undefined,
      });
      setNotice(
        result.retryAfterSeconds > 0
          ? `验证码已发送，${result.retryAfterSeconds} 秒后可重新获取`
          : "验证码已发送，请查收邮箱",
      );
      setMode("reset-complete");
      resetCaptcha();
    } catch (cause) {
      setError(friendlyError(cause));
      resetCaptcha();
    } finally {
      setSubmitting(false);
    }
  };

  const handleReset = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    setSubmitting(true);
    try {
      await resetPassword({ email: email.trim(), code: code.trim(), password });
      toast.success("口令已重置，请使用新口令登录");
      setMode("login");
      setPassword("");
      setCode("");
      setNotice(null);
    } catch (cause) {
      setError(friendlyError(cause));
    } finally {
      setSubmitting(false);
    }
  };

  const minLength = authConfig?.passwordMinLength ?? 12;

  return (
    <div className="web-auth">
      <div className="web-auth__card">
        <div className="web-auth__brand">
          <span className="web-sidebar__logo" aria-hidden="true">
            O
          </span>
          <h1 className="web-auth__title">OshiCal</h1>
          <p className="web-auth__subtitle">
            {mode === "login" ? "登录以同步你关注的主播日程" : "通过邮箱验证码重置口令"}
          </p>
        </div>

        {config.error ? (
          <p className="web-field__error" role="alert">
            {friendlyError(config.error)}
          </p>
        ) : null}

        {error ? (
          <p className="web-field__error" role="alert">
            {error}
          </p>
        ) : null}
        {notice ? (
          <p className="web-form__notice" role="status">
            {notice}
          </p>
        ) : null}

        {mode === "login" ? (
          <form className="web-form" onSubmit={handleLogin}>
            <Field label="邮箱" htmlFor="login-email" required>
              <TextInput
                id="login-email"
                type="email"
                autoComplete="username"
                value={email}
                onChange={(event) => setEmail(event.target.value)}
                required
              />
            </Field>
            <Field label="口令" htmlFor="login-password" required>
              <TextInput
                id="login-password"
                type="password"
                autoComplete="current-password"
                value={password}
                onChange={(event) => setPassword(event.target.value)}
                required
              />
            </Field>
            {useCaptcha && authConfig?.captchaSiteKey ? (
              <Turnstile siteKey={authConfig.captchaSiteKey} onToken={setCaptchaToken} resetKey={captchaKey} />
            ) : null}
            <Button type="submit" variant="primary" loading={submitting} className="web-btn--block">
              登录
            </Button>
            <div className="web-auth__links">
              <button
                type="button"
                className="web-link"
                onClick={() => {
                  setMode("reset-request");
                  setError(null);
                }}
              >
                忘记口令
              </button>
              {authConfig?.registrationEnabled ? (
                <a className="web-link" href="#/register">
                  注册新账号
                </a>
              ) : null}
            </div>
          </form>
        ) : null}

        {mode === "reset-request" ? (
          <form className="web-form" onSubmit={handleSendCode}>
            <Field label="注册邮箱" htmlFor="reset-email" required hint="我们会向该邮箱发送 6 位验证码">
              <TextInput
                id="reset-email"
                type="email"
                autoComplete="username"
                value={email}
                onChange={(event) => setEmail(event.target.value)}
                required
              />
            </Field>
            {useCaptcha && authConfig?.captchaSiteKey ? (
              <Turnstile siteKey={authConfig.captchaSiteKey} onToken={setCaptchaToken} resetKey={captchaKey} />
            ) : null}
            <Button type="submit" variant="primary" loading={submitting} className="web-btn--block">
              发送验证码
            </Button>
            <div className="web-auth__links">
              <button type="button" className="web-link" onClick={() => setMode("login")}>
                返回登录
              </button>
            </div>
          </form>
        ) : null}

        {mode === "reset-complete" ? (
          <form className="web-form" onSubmit={handleReset}>
            <Field label="邮箱" htmlFor="reset-email-2" required>
              <TextInput id="reset-email-2" type="email" value={email} readOnly />
            </Field>
            <Field label="验证码" htmlFor="reset-code" required>
              <TextInput
                id="reset-code"
                inputMode="numeric"
                autoComplete="one-time-code"
                value={code}
                onChange={(event) => setCode(event.target.value)}
                required
              />
            </Field>
            <Field
              label="新口令"
              htmlFor="reset-password"
              required
              hint={`至少 ${minLength} 位`}
            >
              <TextInput
                id="reset-password"
                type="password"
                autoComplete="new-password"
                value={password}
                onChange={(event) => setPassword(event.target.value)}
                required
              />
            </Field>
            <Button type="submit" variant="primary" loading={submitting} className="web-btn--block">
              重置口令
            </Button>
            <div className="web-auth__links">
              <button type="button" className="web-link" onClick={() => setMode("login")}>
                返回登录
              </button>
            </div>
          </form>
        ) : null}
      </div>
    </div>
  );
}
