/**
 * 注册页（两步）：
 * 1. 邮箱 + 人机验证 → `POST /register/request-code`；
 * 2. 验证码 + 昵称 + 口令 → `POST /register/complete`，成功即拿到会话。
 *
 * `GET /auth-config` 的 `registrationEnabled === false` 时直接提示关闭注册。
 */

import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { Turnstile } from "../components/Turnstile";
import { Button, Field, TextInput } from "../components/ui";
import {
  completeRegister,
  friendlyError,
  getAuthConfig,
  requestRegisterCode,
} from "../lib/api";
import { navigate } from "../lib/router";
import { useSession } from "../lib/session";
import { useToast } from "../lib/toast";
import { useResource } from "../lib/useResource";

export function RegisterPage(): ReactNode {
  const session = useSession();
  const toast = useToast();
  const config = useResource(() => getAuthConfig(), []);
  const [step, setStep] = useState<1 | 2>(1);
  const [email, setEmail] = useState("");
  const [code, setCode] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [password, setPassword] = useState("");
  const [captchaToken, setCaptchaToken] = useState<string | null>(null);
  const [captchaKey, setCaptchaKey] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [cooldown, setCooldown] = useState(0);

  // 验证码发送冷却倒计时
  useEffect(() => {
    if (cooldown <= 0) return;
    const timer = window.setInterval(() => {
      setCooldown((value) => (value <= 1 ? 0 : value - 1));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [cooldown]);

  const authConfig = config.data;
  const useCaptcha = authConfig?.captchaProvider === "turnstile" && Boolean(authConfig.captchaSiteKey);
  const minLength = authConfig?.passwordMinLength ?? 12;

  const resetCaptcha = () => {
    setCaptchaToken(null);
    setCaptchaKey((value) => value + 1);
  };

  const handleSendCode = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    setSubmitting(true);
    try {
      const result = await requestRegisterCode({
        email: email.trim(),
        captchaToken: captchaToken ?? undefined,
      });
      setCooldown(result.retryAfterSeconds > 0 ? result.retryAfterSeconds : 60);
      setStep(2);
      resetCaptcha();
      toast.success("验证码已发送");
    } catch (cause) {
      setError(friendlyError(cause));
      resetCaptcha();
    } finally {
      setSubmitting(false);
    }
  };

  const handleComplete = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    setSubmitting(true);
    try {
      const view = await completeRegister({
        email: email.trim(),
        code: code.trim(),
        password,
        displayName: displayName.trim(),
      });
      session.setSession(view);
      toast.success("注册成功");
      navigate("/schedules", { replace: true });
    } catch (cause) {
      setError(friendlyError(cause));
    } finally {
      setSubmitting(false);
    }
  };

  if (authConfig && !authConfig.registrationEnabled) {
    return (
      <div className="web-auth">
        <div className="web-auth__card">
          <h1 className="web-auth__title">注册已关闭</h1>
          <p className="web-auth__subtitle">管理员暂时关闭了开放注册，请联系管理员开通账号。</p>
          <a className="web-link" href="#/login">
            返回登录
          </a>
        </div>
      </div>
    );
  }

  return (
    <div className="web-auth">
      <div className="web-auth__card">
        <div className="web-auth__brand">
          <span className="web-sidebar__logo" aria-hidden="true">
            O
          </span>
          <h1 className="web-auth__title">注册 OshiCal</h1>
          <p className="web-auth__subtitle">
            {step === 1 ? "第一步：验证邮箱" : "第二步：设置昵称与口令"}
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

        {step === 1 ? (
          <form className="web-form" onSubmit={handleSendCode}>
            <Field label="邮箱" htmlFor="register-email" required hint="用于接收验证码与找回口令">
              <TextInput
                id="register-email"
                type="email"
                autoComplete="email"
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
              <a className="web-link" href="#/login">
                已有账号，去登录
              </a>
            </div>
          </form>
        ) : (
          <form className="web-form" onSubmit={handleComplete}>
            <Field label="邮箱" htmlFor="register-email-readonly" required>
              <TextInput id="register-email-readonly" type="email" value={email} readOnly />
            </Field>
            <Field label="验证码" htmlFor="register-code" required>
              <TextInput
                id="register-code"
                inputMode="numeric"
                autoComplete="one-time-code"
                value={code}
                onChange={(event) => setCode(event.target.value)}
                required
              />
            </Field>
            <Field label="昵称" htmlFor="register-name" required hint="展示在网页端与通知里，2–24 个字符">
              <TextInput
                id="register-name"
                autoComplete="nickname"
                value={displayName}
                onChange={(event) => setDisplayName(event.target.value)}
                required
              />
            </Field>
            <Field label="口令" htmlFor="register-password" required hint={`至少 ${minLength} 位，建议混合大小写与符号`}>
              <TextInput
                id="register-password"
                type="password"
                autoComplete="new-password"
                value={password}
                onChange={(event) => setPassword(event.target.value)}
                required
              />
            </Field>
            <Button type="submit" variant="primary" loading={submitting} className="web-btn--block">
              完成注册
            </Button>
            <div className="web-auth__links">
              <Button
                size="sm"
                variant="subtle"
                onClick={() => setStep(1)}
                disabled={submitting}
                type="button"
              >
                改邮箱
              </Button>
              <Button
                size="sm"
                variant="subtle"
                onClick={() => {
                  setError(null);
                  setSubmitting(true);
                  requestRegisterCode({ email: email.trim() })
                    .then((result) => {
                      setCooldown(result.retryAfterSeconds > 0 ? result.retryAfterSeconds : 60);
                      toast.success("验证码已重新发送");
                    })
                    .catch((cause: unknown) => setError(friendlyError(cause)))
                    .finally(() => setSubmitting(false));
                }}
                disabled={submitting || cooldown > 0}
                type="button"
              >
                {cooldown > 0 ? `${cooldown}s 后重发` : "重新发送"}
              </Button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
}
