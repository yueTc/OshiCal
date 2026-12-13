/**
 * 应用骨架：侧边栏 + 顶栏 + 内容区。
 *
 * 导航项按角色过滤：非管理员看不到「管理」分组；`#/admin/*` 的守卫在 `App.tsx`。
 * 顶栏展示同步连接状态、未读通知数、当前用户与退出入口。
 */

import { useEffect, useState, type ReactNode } from "react";
import { isActive, navigate, type Route } from "../lib/router";
import { useSession } from "../lib/session";
import { useSync } from "../lib/useSync";
import type { SyncStatus } from "../lib/useSync";

interface NavItem {
  path: string;
  label: string;
  /** 需要展示的未读数来源。 */
  badge?: "notifications" | "announcements";
}

const USER_NAV: NavItem[] = [
  { path: "/schedules", label: "日程" },
  { path: "/catalog", label: "目录" },
  { path: "/subscriptions", label: "我的订阅" },
  { path: "/applications", label: "主播申请" },
  { path: "/announcements", label: "公告", badge: "announcements" },
  { path: "/notifications", label: "通知", badge: "notifications" },
  { path: "/feedback", label: "反馈" },
  { path: "/profile", label: "账号" },
];

const ADMIN_NAV: NavItem[] = [
  { path: "/admin/users", label: "用户" },
  { path: "/admin/catalog", label: "目录" },
  { path: "/admin/applications", label: "申请审核" },
  { path: "/admin/ai", label: "AI 与集成" },
  { path: "/admin/announcements", label: "公告" },
  { path: "/admin/feedback", label: "反馈" },
  { path: "/admin/audit", label: "审计" },
];

const STATUS_TEXT: Record<SyncStatus, string> = {
  idle: "未连接",
  connecting: "连接中",
  live: "实时同步",
  offline: "已断开，重连中",
};

export function Layout({ route, children }: { route: Route; children: ReactNode }): ReactNode {
  const session = useSession();
  const sync = useSync();
  const [navOpen, setNavOpen] = useState(false);

  // 路由变化时收起移动端抽屉
  useEffect(() => {
    setNavOpen(false);
  }, [route.path]);

  const renderNav = (items: NavItem[]) =>
    items.map((item) => {
      const active = isActive(route.path, item.path);
      const badge =
        item.badge === "notifications"
          ? sync.unreadNotifications
          : item.badge === "announcements"
            ? sync.unreadAnnouncements
            : 0;
      return (
        <li key={item.path}>
          <a
            className={`web-nav__link${active ? " is-active" : ""}`}
            href={`#${item.path}`}
            aria-current={active ? "page" : undefined}
          >
            <span>{item.label}</span>
            {badge > 0 ? <span className="web-nav__badge">{badge > 99 ? "99+" : badge}</span> : null}
          </a>
        </li>
      );
    });

  return (
    <div className={`web-shell${navOpen ? " is-nav-open" : ""}`}>
      <aside className="web-sidebar" aria-label="主导航">
        <div className="web-sidebar__brand">
          <span className="web-sidebar__logo" aria-hidden="true">
            O
          </span>
          <span className="web-sidebar__name">OshiCal</span>
          <button
            type="button"
            className="web-sidebar__toggle"
            onClick={() => setNavOpen(false)}
            aria-label="收起导航"
          >
            ×
          </button>
        </div>
        <nav className="web-nav">
          <p className="web-nav__group">使用</p>
          <ul>{renderNav(USER_NAV)}</ul>
          {session.isAdmin ? (
            <>
              <p className="web-nav__group">管理</p>
              <ul>{renderNav(ADMIN_NAV)}</ul>
            </>
          ) : null}
        </nav>
        <div className="web-sidebar__foot">
          <span className={`web-sync web-sync--${sync.status}`}>
            <span className="web-sync__dot" aria-hidden="true" />
            {STATUS_TEXT[sync.status]}
          </span>
        </div>
      </aside>

      <div className="web-main">
        <header className="web-topbar">
          <button
            type="button"
            className="web-topbar__menu"
            onClick={() => setNavOpen((open) => !open)}
            aria-label="展开导航"
            aria-expanded={navOpen}
          >
            ☰
          </button>
          <div className="web-topbar__title">{pageTitle(route.path)}</div>
          <div className="web-topbar__right">
            <a className="web-topbar__bell" href="#/notifications" aria-label="查看通知">
              <span aria-hidden="true">🔔</span>
              {sync.unreadNotifications > 0 ? (
                <span className="web-topbar__count">{sync.unreadNotifications}</span>
              ) : null}
            </a>
            <span className="web-topbar__user" title={session.user?.email ?? ""}>
              {session.user?.displayName ?? ""}
              {session.isAdmin ? <span className="web-badge web-badge--info">管理员</span> : null}
            </span>
            <button
              type="button"
              className="web-btn web-btn--subtle web-btn--sm"
              onClick={() => {
                void session.signOut();
              }}
            >
              退出
            </button>
          </div>
        </header>
        <main className="web-content">{children}</main>
        <nav className="web-tabbar" aria-label="快捷导航">
          {USER_NAV.slice(0, 5).map((item) => {
            const active = isActive(route.path, item.path);
            return (
              <a
                key={item.path}
                href={`#${item.path}`}
                className={`web-tabbar__item${active ? " is-active" : ""}`}
                aria-current={active ? "page" : undefined}
              >
                {item.label}
                {item.badge === "notifications" && sync.unreadNotifications > 0 ? (
                  <span className="web-nav__badge">{sync.unreadNotifications}</span>
                ) : null}
              </a>
            );
          })}
        </nav>
      </div>
    </div>
  );
}

/** 路径 → 页面标题（顶栏）。 */
export function pageTitle(path: string): string {
  const table: Record<string, string> = {
    "/catalog": "主播目录",
    "/subscriptions": "我的订阅",
    "/schedules": "日程",
    "/applications": "主播申请",
    "/announcements": "公告",
    "/notifications": "通知",
    "/feedback": "反馈",
    "/profile": "账号",
    "/admin/users": "用户管理",
    "/admin/catalog": "目录管理",
    "/admin/applications": "申请审核",
    "/admin/ai": "AI 与集成",
    "/admin/announcements": "公告管理",
    "/admin/feedback": "反馈处理",
    "/admin/audit": "审计日志",
    "/login": "登录",
    "/register": "注册",
    "/setup": "初始化",
  };
  return table[path] ?? "OshiCal";
}

/** 供页面内部跳转使用。 */
export function go(path: string): void {
  navigate(path);
}
