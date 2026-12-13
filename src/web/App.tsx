/**
 * 网页端根组件。
 *
 * 职责：
 * 1. 组合 Provider（Toast → Session → Sync），Sync 依赖 Session，顺序不可颠倒；
 * 2. hash 路由表（无路由库，路径来自 `lib/router.ts` 的 `useRoute()`）；
 * 3. 会话守卫：未登录只能停留在 `#/login`、`#/register`、`#/setup`；
 * 4. 权限守卫：非管理员访问 `#/admin/*` 一律送回首页；登录后落地页是日程（`HOME_PATH`）。
 */

import { useEffect, type ReactNode } from "react";
import { Layout } from "./components/Layout";
import { EmptyState, LoadingState } from "./components/ui";
import { navigate, useRoute } from "./lib/router";
import { SessionProvider, useSession } from "./lib/session";
import { ThemeProvider } from "./lib/theme";
import { ToastProvider } from "./lib/toast";
import { SyncProvider } from "./lib/useSync";

import { LoginPage } from "./pages/LoginPage";
import { RegisterPage } from "./pages/RegisterPage";
import { SetupPage } from "./pages/SetupPage";
import { CatalogPage } from "./pages/CatalogPage";
import { SubscriptionsPage } from "./pages/SubscriptionsPage";
import { SchedulesPage } from "./pages/SchedulesPage";
import { ApplicationsPage } from "./pages/ApplicationsPage";
import { AnnouncementsPage } from "./pages/AnnouncementsPage";
import { NotificationsPage } from "./pages/NotificationsPage";
import { FeedbackPage } from "./pages/FeedbackPage";
import { ProfilePage } from "./pages/ProfilePage";
import { AdminUsersPage } from "./pages/AdminUsersPage";
import { AdminCatalogPage } from "./pages/AdminCatalogPage";
import { AdminApplicationsPage } from "./pages/AdminApplicationsPage";
import { AdminAiPage } from "./pages/AdminAiPage";
import { AdminAnnouncementsPage } from "./pages/AdminAnnouncementsPage";
import { AdminFeedbackPage } from "./pages/AdminFeedbackPage";
import { AdminAuditPage } from "./pages/AdminAuditPage";

/** 免登录页面。 */
const PUBLIC_PATHS: ReadonlySet<string> = new Set(["/login", "/register", "/setup"]);

/** 登录后的默认落地页。 */
const HOME_PATH = "/schedules";
const LOGIN_PATH = "/login";

/** 已登录页面：路径 → 组件。 */
const AUTHENTICATED_PAGES: Record<string, () => ReactNode> = {
  "/catalog": CatalogPage,
  "/subscriptions": SubscriptionsPage,
  "/schedules": SchedulesPage,
  "/applications": ApplicationsPage,
  "/announcements": AnnouncementsPage,
  "/notifications": NotificationsPage,
  "/feedback": FeedbackPage,
  "/profile": ProfilePage,
};

/** 管理端页面：路径 → 组件（需要 `role === "admin"`）。 */
const ADMIN_PAGES: Record<string, () => ReactNode> = {
  "/admin/users": AdminUsersPage,
  "/admin/catalog": AdminCatalogPage,
  "/admin/applications": AdminApplicationsPage,
  "/admin/ai": AdminAiPage,
  "/admin/announcements": AdminAnnouncementsPage,
  "/admin/feedback": AdminFeedbackPage,
  "/admin/audit": AdminAuditPage,
};

function NotFound({ path }: { path: string }): ReactNode {
  return (
    <EmptyState
      title="页面不存在"
      description={`没有找到 ${path || "#/"} 对应的页面。`}
      action={
        <button type="button" className="web-link" onClick={() => navigate(HOME_PATH)}>
          返回日程
        </button>
      }
    />
  );
}

function Routes(): ReactNode {
  const route = useRoute();
  const session = useSession();
  const { status, isAdmin } = session;
  const path = route.path;
  const isPublicPath = PUBLIC_PATHS.has(path);
  const isAdminPath = path === "/admin" || path.startsWith("/admin/");

  // 守卫跳转统一放在 effect 里：渲染期间不产生副作用
  useEffect(() => {
    if (status === "loading") return;
    // 根路径：按登录态分流
    if (path === "" || path === "/") {
      navigate(status === "authenticated" ? HOME_PATH : LOGIN_PATH, { replace: true });
      return;
    }
    if (status === "anonymous") {
      if (!isPublicPath) navigate(LOGIN_PATH, { replace: true });
      return;
    }
    // 已登录还停在登录/注册页 → 回目录
    if (path === LOGIN_PATH || path === "/register") {
      navigate(HOME_PATH, { replace: true });
      return;
    }
    if (isAdminPath && !isAdmin) navigate(HOME_PATH, { replace: true });
  }, [path, status, isAdmin, isPublicPath, isAdminPath]);

  // 会话校验中
  if (status === "loading") {
    return (
      <div className="web-boot">
        <LoadingState label="正在校验会话…" />
      </div>
    );
  }

  // 免登录页面：不套布局
  if (status === "anonymous") {
    if (path === LOGIN_PATH) return <LoginPage />;
    if (path === "/register") return <RegisterPage />;
    if (path === "/setup") return <SetupPage />;
    // 未登录访问受保护页面时，effect 已发起跳转，这里给出占位避免白屏
    return (
      <div className="web-boot">
        <LoadingState label="正在跳转到登录页…" />
      </div>
    );
  }

  // 已登录的免登录页面（仅 /setup 有意义：展示初始化已完成状态）
  if (path === "/setup") return <SetupPage />;

  const Page = ADMIN_PAGES[path] ?? AUTHENTICATED_PAGES[path];
  const allowed = Page !== undefined && (!isAdminPath || isAdmin);

  return (
    <Layout route={route}>
      {allowed && Page ? <Page /> : <NotFound path={path} />}
    </Layout>
  );
}

export function App(): ReactNode {
  return (
    <ThemeProvider>
      <ToastProvider>
        <SessionProvider>
          <SyncProvider>
            <Routes />
          </SyncProvider>
        </SessionProvider>
      </ToastProvider>
    </ThemeProvider>
  );
}

export default App;
