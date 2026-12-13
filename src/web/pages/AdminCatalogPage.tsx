/**
 * 管理端 · 目录与授权：上下架主播条目、调整排序，并为条目分配/撤销日程维护授权。
 */

import { useState, type FormEvent, type ReactNode } from "react";
import {
  Badge,
  Button,
  DataTable,
  EmptyState,
  ErrorState,
  Field,
  Modal,
  Select,
  Skeleton,
  TextInput,
  type Column,
} from "../components/ui";
import {
  adminCreateCatalogEntry,
  adminGrantManager,
  adminListCatalog,
  adminListStreamerManagers,
  adminRevokeManager,
  adminSearchBilibiliAccounts,
  adminUpdateCatalogEntry,
  friendlyError,
  type BiliSearchItem,
} from "../lib/api";
import { formatDateTime } from "../lib/format";
import { useResource } from "../lib/useResource";
import { useToast } from "../lib/toast";
import type { CatalogEntryView, CatalogStatus, ManagerView } from "../lib/types";

const STATUS_LABEL: Record<CatalogStatus, string> = {
  draft: "草稿",
  listed: "已上架",
  unlisted: "已下架",
  archived: "已归档",
};

const STATUS_TONE: Record<CatalogStatus, "ok" | "warn" | "danger" | "muted" | "info"> = {
  draft: "muted",
  listed: "ok",
  unlisted: "warn",
  archived: "danger",
};

export function AdminCatalogPage(): ReactNode {
  const toast = useToast();
  const catalog = useResource<CatalogEntryView[]>(() => adminListCatalog({ includeHidden: true }), []);
  const [createOpen, setCreateOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [keyword, setKeyword] = useState("");
  const [searching, setSearching] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [searchResults, setSearchResults] = useState<BiliSearchItem[] | null>(null);
  const [busyMid, setBusyMid] = useState<string | null>(null);
  const [streamerId, setStreamerId] = useState("");
  const [createStatus, setCreateStatus] = useState<CatalogStatus>("listed");
  const [sortOrder, setSortOrder] = useState("0");
  const [formError, setFormError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [pending, setPending] = useState<number | null>(null);
  const [managerTarget, setManagerTarget] = useState<CatalogEntryView | null>(null);
  const [grantUserId, setGrantUserId] = useState("");
  const [granting, setGranting] = useState(false);

  const managers = useResource<ManagerView[]>(
    () => (managerTarget ? adminListStreamerManagers(managerTarget.streamerId) : Promise.resolve([])),
    [managerTarget?.streamerId],
    { enabled: managerTarget !== null },
  );

  const submitCreate = async (event: FormEvent) => {
    event.preventDefault();
    setFormError(null);
    const mid = streamerId.trim();
    const order = Number.parseInt(sortOrder, 10);
    if (!/^[0-9]{1,20}$/.test(mid)) {
      setFormError("请填写 B 站数字 UID");
      return;
    }
    setSubmitting(true);
    try {
      await adminCreateCatalogEntry({
        mid,
        status: createStatus,
        sortOrder: Number.isFinite(order) ? order : 0,
      });
      toast.success("已加入目录");
      setCreateOpen(false);
      setStreamerId("");
      await catalog.reload();
    } catch (cause) {
      setFormError(friendlyError(cause));
    } finally {
      setSubmitting(false);
    }
  };

  const runSearch = async (event?: FormEvent) => {
    event?.preventDefault();
    const text = keyword.trim();
    if (text.length === 0) {
      setSearchError("请输入主播昵称或 UID");
      return;
    }
    setSearchError(null);
    setSearching(true);
    try {
      const items = await adminSearchBilibiliAccounts(text);
      setSearchResults(items);
      if (items.length === 0) setSearchError("没有搜到匹配的主播，换个关键词试试");
    } catch (cause) {
      setSearchResults(null);
      setSearchError(friendlyError(cause));
    } finally {
      setSearching(false);
    }
  };

  /**
   * 搜索结果直接入库上架：本地没有这个 MID 时由服务端先建 `streamers` 行再落目录，
   * 已有但未上架的条目改成 listed，已在架的直接跳过。
   */
  const addFromSearch = async (item: BiliSearchItem) => {
    setBusyMid(item.mid);
    try {
      if (item.streamerId !== null && item.catalogStatus !== null) {
        await adminUpdateCatalogEntry(item.streamerId, { status: "listed" });
        toast.success(`${item.name} 已上架`);
      } else {
        const created = await adminCreateCatalogEntry({
          mid: item.mid,
          name: item.name,
          avatarUrl: item.avatarUrl,
          roomId: item.roomId ?? undefined,
          status: "listed",
          sortOrder: rows.length,
        });
        toast.success(`${created.name} 已加入目录`);
      }
      setSearchResults((current) =>
        (current ?? []).map((entry) =>
          entry.mid === item.mid
            ? {
                ...entry,
                streamerId: entry.streamerId ?? -1,
                catalogStatus: "listed" as CatalogStatus,
              }
            : entry,
        ),
      );
      await catalog.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setBusyMid(null);
    }
  };

  const changeStatus = async (entry: CatalogEntryView, next: CatalogStatus) => {
    setPending(entry.streamerId);
    try {
      await adminUpdateCatalogEntry(entry.streamerId, { status: next });
      toast.success("状态已更新");
      await catalog.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setPending(null);
    }
  };

  /**
   * 归档：路由表只有 `PATCH /admin/catalog/{streamer_id}`，没有 DELETE，
   * 因此「移除」用状态归档实现（用户端只展示 `listed` 条目）。
   */
  const archive = async (entry: CatalogEntryView) => {
    setPending(entry.streamerId);
    try {
      await adminUpdateCatalogEntry(entry.streamerId, { status: "archived" });
      toast.success("已归档");
      await catalog.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setPending(null);
    }
  };

  const grant = async (event: FormEvent) => {
    event.preventDefault();
    if (!managerTarget) return;
    const userId = Number.parseInt(grantUserId, 10);
    if (!Number.isFinite(userId)) {
      toast.error("请填写数字用户 ID");
      return;
    }
    setGranting(true);
    try {
      await adminGrantManager(managerTarget.streamerId, userId);
      toast.success("已授予维护权限");
      setGrantUserId("");
      managers.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setGranting(false);
    }
  };

  const revoke = async (userId: number) => {
    if (!managerTarget) return;
    try {
      await adminRevokeManager(managerTarget.streamerId, userId);
      toast.success("已撤销权限");
      managers.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    }
  };

  const columns: Array<Column<CatalogEntryView>> = [
    {
      key: "streamer",
      header: "主播",
      render: (item) => (
        <div>
          <div className="web-inline">
            {item.avatarUrl ? (
              <img className="web-avatar" src={item.avatarUrl} alt="" width={32} height={32} />
            ) : null}
            <strong>{item.name}</strong>
            <Badge tone={STATUS_TONE[item.catalogStatus]}>{STATUS_LABEL[item.catalogStatus]}</Badge>
          </div>
          <div className="web-muted">UID {item.mid}</div>
        </div>
      ),
    },
    { key: "sort", header: "排序", render: (item) => item.sortOrder, width: "80px" },
    {
      key: "updated",
      header: "更新时间",
      render: (item) => formatDateTime(item.updatedAt),
    },
    {
      key: "actions",
      header: "",
      align: "right",
      width: "320px",
      render: (item) => (
        <div className="web-inline web-inline--end">
          <Button size="sm" variant="subtle" onClick={() => setManagerTarget(item)}>
            授权
          </Button>
          <Button
            size="sm"
            variant="subtle"
            loading={pending === item.streamerId}
            onClick={() =>
              void changeStatus(item, item.catalogStatus === "listed" ? "unlisted" : "listed")
            }
          >
            {item.catalogStatus === "listed" ? "下架" : "上架"}
          </Button>
          <Button
            size="sm"
            variant="danger"
            loading={pending === item.streamerId}
            disabled={item.catalogStatus === "archived"}
            onClick={() => void archive(item)}
          >
            归档
          </Button>
        </div>
      ),
    },
  ];

  const rows = (catalog.data ?? []).slice().sort((a, b) => a.sortOrder - b.sortOrder);

  return (
    <div className="web-stack">
      <div className="web-toolbar">
        <span className="web-toolbar__meta">{rows.length} 个目录条目</span>
        <div className="web-inline">
          <Button variant="subtle" onClick={() => setCreateOpen(true)}>
            手动 UID
          </Button>
          <Button variant="primary" onClick={() => setSearchOpen(true)}>
            搜索主播加入
          </Button>
        </div>
      </div>

      {catalog.loading ? <Skeleton lines={5} /> : null}
      {catalog.error ? <ErrorState error={catalog.error} onRetry={() => void catalog.reload()} /> : null}
      {!catalog.loading && !catalog.error ? (
        <DataTable columns={columns} rows={rows} rowKey={(item) => item.streamerId} />
      ) : null}

      <Modal
        open={searchOpen}
        title="搜索 B 站 主播并加入目录"
        onClose={() => setSearchOpen(false)}
        footer={
          <div className="web-inline web-inline--end">
            <Button variant="subtle" onClick={() => setSearchOpen(false)}>
              关闭
            </Button>
          </div>
        }
      >
        <form className="web-form" onSubmit={runSearch}>
          <Field
            label="关键词"
            htmlFor="catalog-search"
            hint="昵称、UID 都可以；结果里的「粉丝」来自 B 站搜索接口"
          >
            <div className="web-inline">
              <TextInput
                id="catalog-search"
                value={keyword}
                placeholder="例如：某主播 或 672328094"
                onChange={(event) => setKeyword(event.target.value)}
              />
              <Button variant="primary" type="submit" loading={searching}>
                搜索
              </Button>
            </div>
          </Field>
          {searchError ? (
            <p className="web-field__error" role="alert">
              {searchError}
            </p>
          ) : null}
        </form>

        {searching ? <Skeleton lines={4} /> : null}
        {!searching && searchResults !== null && searchResults.length > 0 ? (
          <ul className="web-stack">
            {searchResults.map((item) => {
              const listed = item.catalogStatus === "listed";
              const known = item.streamerId !== null && item.catalogStatus !== null;
              return (
                <li key={item.mid} className="web-inline web-inline--between">
                  <span className="web-inline">
                    {item.avatarUrl ? (
                      <img className="web-avatar" src={item.avatarUrl} alt="" width={36} height={36} />
                    ) : null}
                    <span>
                      <strong>{item.name}</strong>
                      {item.isLive ? <Badge tone="danger">直播中</Badge> : null}
                      {item.catalogStatus ? (
                        <Badge tone={STATUS_TONE[item.catalogStatus]}>
                          {STATUS_LABEL[item.catalogStatus]}
                        </Badge>
                      ) : (
                        <Badge tone="muted">未加入</Badge>
                      )}
                      <br />
                      <span className="web-muted">
                        UID {item.mid} · {item.fans} 粉丝
                        {item.sign ? ` · ${item.sign.slice(0, 28)}` : ""}
                      </span>
                    </span>
                  </span>
                  <Button
                    size="sm"
                    variant={listed ? "subtle" : "primary"}
                    disabled={listed}
                    loading={busyMid === item.mid}
                    onClick={() => void addFromSearch(item)}
                  >
                    {listed ? "已在架" : known ? "上架" : "加入目录"}
                  </Button>
                </li>
              );
            })}
          </ul>
        ) : null}
        {!searching && searchResults !== null && searchResults.length === 0 ? (
          <EmptyState title="没有匹配结果" />
        ) : null}
      </Modal>

      <Modal
        open={createOpen}
        title="手动填写 UID"
        onClose={() => setCreateOpen(false)}
        footer={
          <div className="web-inline web-inline--end">
            <Button variant="subtle" onClick={() => setCreateOpen(false)}>
              取消
            </Button>
            <Button variant="primary" loading={submitting} onClick={(event) => void submitCreate(event)}>
              创建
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
          <Field
            label="主播 UID"
            htmlFor="catalog-mid"
            required
            hint="B 站数字 UID；库里没有该主播时会自动建档"
          >
            <TextInput
              id="catalog-mid"
              inputMode="numeric"
              value={streamerId}
              onChange={(event) => setStreamerId(event.target.value)}
              required
            />
          </Field>
          <Field label="状态" htmlFor="catalog-status" required>
            <Select
              id="catalog-status"
              value={createStatus}
              onChange={(event) => setCreateStatus(event.target.value as CatalogStatus)}
            >
              {(Object.keys(STATUS_LABEL) as CatalogStatus[]).map((key) => (
                <option key={key} value={key}>
                  {STATUS_LABEL[key]}
                </option>
              ))}
            </Select>
          </Field>
          <Field label="排序" htmlFor="catalog-sort" hint="数值越小越靠前">
            <TextInput
              id="catalog-sort"
              inputMode="numeric"
              value={sortOrder}
              onChange={(event) => setSortOrder(event.target.value)}
            />
          </Field>
        </form>
      </Modal>

      <Modal
        open={managerTarget !== null}
        title={managerTarget ? `维护授权 · ${managerTarget.name}` : "维护授权"}
        onClose={() => setManagerTarget(null)}
        footer={
          <div className="web-inline web-inline--end">
            <Button variant="subtle" onClick={() => setManagerTarget(null)}>
              关闭
            </Button>
          </div>
        }
      >
        <form className="web-form" onSubmit={grant}>
          <Field label="用户 ID" htmlFor="grant-user" hint="授予该用户维护此主播日程的权限">
            <TextInput
              id="grant-user"
              inputMode="numeric"
              value={grantUserId}
              onChange={(event) => setGrantUserId(event.target.value)}
            />
          </Field>
          <div className="web-inline web-inline--end">
            <Button variant="primary" loading={granting} onClick={(event) => void grant(event)}>
              授予
            </Button>
          </div>
        </form>

        {managers.loading ? <Skeleton lines={3} /> : null}
        {managers.error ? <ErrorState error={managers.error} onRetry={() => managers.reload()} /> : null}
        {!managers.loading && !managers.error ? (
          (managers.data ?? []).length === 0 ? (
            <EmptyState title="暂无授权用户" />
          ) : (
            <ul className="web-stack">
              {(managers.data ?? []).map((item) => (
                <li key={item.userId} className="web-inline web-inline--between">
                  <span>
                    {item.displayName} <span className="web-muted">{item.email}</span>{" "}
                    {item.active ? (
                      <Badge tone="ok">生效中</Badge>
                    ) : (
                      <Badge tone="muted">已撤销</Badge>
                    )}
                  </span>
                  {item.active ? (
                    <Button size="sm" variant="danger" onClick={() => void revoke(item.userId)}>
                      撤销
                    </Button>
                  ) : null}
                </li>
              ))}
            </ul>
          )
        ) : null}
      </Modal>
    </div>
  );
}
