/**
 * 管理端 · 用户：搜索、按角色/状态筛选、分页；禁用/恢复/删除、改角色、撤销全部会话。
 */

import { useState, type ReactNode } from "react";
import {
  Badge,
  Button,
  DataTable,
  ErrorState,
  Field,
  Pagination,
  Select,
  Skeleton,
  TextInput,
  type Column,
} from "../components/ui";
import {
  adminDeleteUser,
  adminDisableUser,
  adminRestoreUser,
  adminRevokeUserSessions,
  adminSetUserRole,
  adminListUsers,
  friendlyError,
} from "../lib/api";
import { formatDateTime } from "../lib/format";
import { useResource } from "../lib/useResource";
import { useToast } from "../lib/toast";
import type { Page, UserRole, UserStatus, WebUserView } from "../lib/types";

const LIMIT = 20;

const ROLE_LABEL: Record<UserRole, string> = { user: "普通用户", admin: "管理员" };
const STATUS_LABEL: Record<UserStatus, string> = {
  active: "正常",
  disabled: "已禁用",
  deleted: "已删除",
};

export function AdminUsersPage(): ReactNode {
  const toast = useToast();
  const [query, setQuery] = useState("");
  const [role, setRole] = useState<"" | UserRole>("");
  const [status, setStatus] = useState<"" | UserStatus>("");
  const [page, setPage] = useState(1);
  const [pending, setPending] = useState<number | null>(null);
  const [reloadTick, setReloadTick] = useState(0);

  const users = useResource<Page<WebUserView>>(
    () =>
      adminListUsers({
        query: query.trim() || undefined,
        role: role || undefined,
        status: status || undefined,
        limit: LIMIT,
        offset: (page - 1) * LIMIT,
      }),
    [query, role, status, page, reloadTick],
  );

  const refresh = () => setReloadTick((value) => value + 1);

  const act = async (action: () => Promise<unknown>, done: string, userId: number) => {
    setPending(userId);
    try {
      await action();
      toast.success(done);
      refresh();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setPending(null);
    }
  };

  const columns: Array<Column<WebUserView>> = [
    {
      key: "user",
      header: "用户",
      render: (item) => (
        <div>
          <div className="web-inline">
            <strong>{item.displayName}</strong>
            <Badge tone={item.role === "admin" ? "info" : "muted"}>{ROLE_LABEL[item.role]}</Badge>
            {item.status === "active" ? null : (
              <Badge tone="danger">{STATUS_LABEL[item.status]}</Badge>
            )}
            {item.emailVerifiedAt ? null : <Badge tone="warn">未验证</Badge>}
          </div>
          <div className="web-muted">{item.email}</div>
        </div>
      ),
    },
    {
      key: "stats",
      header: "订阅 / 授权 / 待审",
      render: (item) =>
        `${item.subscriptionCount} / ${item.managedStreamerCount} / ${item.openApplicationCount}`,
    },
    {
      key: "lastLogin",
      header: "最近登录",
      render: (item) => (item.lastLoginAt ? formatDateTime(item.lastLoginAt) : "-"),
    },
    {
      key: "created",
      header: "注册时间",
      render: (item) => formatDateTime(item.createdAt),
    },
    {
      key: "actions",
      header: "",
      align: "right",
      width: "280px",
      render: (item) => (
        <div className="web-inline web-inline--end">
          <Button
            size="sm"
            variant="subtle"
            loading={pending === item.id}
            onClick={() =>
              void act(
                () => adminSetUserRole(item.id, item.role === "admin" ? "user" : "admin"),
                item.role === "admin" ? "已降为普通用户" : "已设为管理员",
                item.id,
              )
            }
          >
            {item.role === "admin" ? "降为用户" : "设为管理员"}
          </Button>
          {item.status === "active" ? (
            <Button
              size="sm"
              variant="danger"
              loading={pending === item.id}
              onClick={() => void act(() => adminDisableUser(item.id), "已禁用", item.id)}
            >
              禁用
            </Button>
          ) : (
            <Button
              size="sm"
              variant="subtle"
              loading={pending === item.id}
              onClick={() => void act(() => adminRestoreUser(item.id), "已恢复", item.id)}
            >
              恢复
            </Button>
          )}
          <Button
            size="sm"
            variant="subtle"
            loading={pending === item.id}
            onClick={() => void act(() => adminRevokeUserSessions(item.id), "已撤销全部会话", item.id)}
          >
            踢下线
          </Button>
          <Button
            size="sm"
            variant="danger"
            loading={pending === item.id}
            onClick={() => void act(() => adminDeleteUser(item.id), "已删除", item.id)}
          >
            删除
          </Button>
        </div>
      ),
    },
  ];

  return (
    <div className="web-stack">
      <div className="web-toolbar web-toolbar--filters">
        <Field label="搜索" htmlFor="admin-user-q">
          <TextInput
            id="admin-user-q"
            placeholder="邮箱或昵称"
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setPage(1);
            }}
          />
        </Field>
        <Field label="角色" htmlFor="admin-user-role">
          <Select
            id="admin-user-role"
            value={role}
            onChange={(event) => {
              setRole(event.target.value as "" | UserRole);
              setPage(1);
            }}
          >
            <option value="">全部</option>
            <option value="user">普通用户</option>
            <option value="admin">管理员</option>
          </Select>
        </Field>
        <Field label="状态" htmlFor="admin-user-status">
          <Select
            id="admin-user-status"
            value={status}
            onChange={(event) => {
              setStatus(event.target.value as "" | UserStatus);
              setPage(1);
            }}
          >
            <option value="">全部</option>
            <option value="active">正常</option>
            <option value="disabled">已禁用</option>
            <option value="deleted">已删除</option>
          </Select>
        </Field>
        <Button variant="subtle" onClick={() => void users.reload()}>
          刷新
        </Button>
      </div>

      {users.loading ? <Skeleton lines={5} /> : null}
      {users.error ? <ErrorState error={users.error} onRetry={() => void users.reload()} /> : null}
      {!users.loading && !users.error && users.data ? (
        <>
          <DataTable
            columns={columns}
            rows={users.data.items}
            rowKey={(item) => item.id}
            caption={`共 ${users.data.total} 位用户`}
          />
          <Pagination
            page={page}
            limit={users.data.limit || LIMIT}
            total={users.data.total}
            onChange={setPage}
          />
        </>
      ) : null}
    </div>
  );
}
