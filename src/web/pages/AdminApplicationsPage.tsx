/**
 * 管理端 · 主播申请审核：按状态筛选、分页，通过 / 驳回 / 要求补充资料。
 */

import { useState, type FormEvent, type ReactNode } from "react";
import {
  Badge,
  Button,
  DataTable,
  ErrorState,
  Field,
  Modal,
  Pagination,
  Select,
  Skeleton,
  TextArea,
  TextInput,
  type Column,
} from "../components/ui";
import {
  adminApproveApplication,
  adminListApplications,
  adminRejectApplication,
  adminRequestApplicationInfo,
  friendlyError,
} from "../lib/api";
import { formatDateTime } from "../lib/format";
import { useResource } from "../lib/useResource";
import { useToast } from "../lib/toast";
import type { ApplicationStatus, ApplicationView, Page } from "../lib/types";

const LIMIT = 20;

const STATUS_LABEL: Record<ApplicationStatus, string> = {
  pending: "待审核",
  need_info: "待补充",
  approved: "已通过",
  rejected: "已驳回",
  cancelled: "已撤回",
};

const STATUS_TONE: Record<ApplicationStatus, "ok" | "warn" | "danger" | "muted" | "info"> = {
  pending: "warn",
  need_info: "info",
  approved: "ok",
  rejected: "danger",
  cancelled: "muted",
};

type Action = "approve" | "reject" | "request-info";

const ACTION_TITLE: Record<Action, string> = {
  approve: "通过申请",
  reject: "驳回申请",
  "request-info": "要求补充资料",
};

export function AdminApplicationsPage(): ReactNode {
  const toast = useToast();
  const [status, setStatus] = useState<"" | ApplicationStatus>("pending");
  const [page, setPage] = useState(1);
  const [tick, setTick] = useState(0);
  const [target, setTarget] = useState<{ item: ApplicationView; action: Action } | null>(null);
  const [message, setMessage] = useState("");
  const [canonical, setCanonical] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const list = useResource<Page<ApplicationView>>(
    () =>
      adminListApplications({
        status: status || undefined,
        limit: LIMIT,
        offset: (page - 1) * LIMIT,
      }),
    [status, page, tick],
  );

  const open = (item: ApplicationView, action: Action) => {
    setTarget({ item, action });
    setMessage("");
    setCanonical(item.requestedMid);
    setError(null);
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!target) return;
    setError(null);
    setSubmitting(true);
    try {
      const note = message.trim();
      if (target.action === "approve") {
        const streamerMid = canonical.trim();
        if (!/^[0-9]{1,20}$/.test(streamerMid)) {
          setError("请填写要落库的主播 B 站 UID");
          return;
        }
        await adminApproveApplication(target.item.id, {
          mid: streamerMid,
          message: note || undefined,
        });
        toast.success("已通过");
      } else if (target.action === "reject") {
        if (!note) {
          setError("请填写驳回理由");
          return;
        }
        await adminRejectApplication(target.item.id, { message: note });
        toast.success("已驳回");
      } else {
        if (!note) {
          setError("请说明需要补充的内容");
          return;
        }
        await adminRequestApplicationInfo(target.item.id, { message: note });
        toast.success("已要求补充资料");
      }
      setTarget(null);
      setTick((value) => value + 1);
    } catch (cause) {
      setError(friendlyError(cause));
    } finally {
      setSubmitting(false);
    }
  };

  const columns: Array<Column<ApplicationView>> = [
    {
      key: "applicant",
      header: "请",
      render: (item) => (
        <div>
          <div className="web-inline">
            <strong>{item.requestedName}</strong>
            <Badge tone={STATUS_TONE[item.status]}>{STATUS_LABEL[item.status]}</Badge>
          </div>
          <div className="web-muted">UID {item.requestedMid}</div>
          <div className="web-muted">
            {item.applicantDisplayName} · {item.applicantEmail}
          </div>
        </div>
      ),
    },
    {
      key: "reason",
      header: "理由",
      render: (item) => <p className="web-clamp">{item.reason}</p>,
    },
    {
      key: "created",
      header: "提交时间",
      render: (item) => formatDateTime(item.createdAt),
      width: "160px",
    },
    {
      key: "actions",
      header: "",
      align: "right",
      width: "260px",
      render: (item) => (
        <div className="web-inline web-inline--end">
          <Button size="sm" variant="primary" onClick={() => open(item, "approve")}>
            通过
          </Button>
          <Button size="sm" variant="subtle" onClick={() => open(item, "request-info")}>
            补充资料
          </Button>
          <Button size="sm" variant="danger" onClick={() => open(item, "reject")}>
            驳回
          </Button>
        </div>
      ),
    },
  ];

  return (
    <div className="web-stack">
      <div className="web-toolbar web-toolbar--filters">
        <Field label="状态" htmlFor="admin-app-status">
          <Select
            id="admin-app-status"
            value={status}
            onChange={(event) => {
              setStatus(event.target.value as "" | ApplicationStatus);
              setPage(1);
            }}
          >
            <option value="">全部</option>
            {(Object.keys(STATUS_LABEL) as ApplicationStatus[]).map((key) => (
              <option key={key} value={key}>
                {STATUS_LABEL[key]}
              </option>
            ))}
          </Select>
        </Field>
        <Button variant="subtle" onClick={() => setTick((value) => value + 1)}>
          刷新
        </Button>
      </div>

      {list.loading ? <Skeleton lines={5} /> : null}
      {list.error ? <ErrorState error={list.error} onRetry={() => void list.reload()} /> : null}
      {!list.loading && !list.error && list.data ? (
        <>
          <DataTable
            columns={columns}
            rows={list.data.items}
            rowKey={(item) => item.id}
            caption={`共 ${list.data.total} 条申请`}
          />
          <Pagination
            page={page}
            limit={list.data.limit || LIMIT}
            total={list.data.total}
            onChange={setPage}
          />
        </>
      ) : null}

      <Modal
        open={target !== null}
        title={target ? ACTION_TITLE[target.action] : ""}
        onClose={() => setTarget(null)}
        footer={
          <div className="web-inline web-inline--end">
            <Button variant="subtle" onClick={() => setTarget(null)}>
              取消
            </Button>
            <Button
              variant={target?.action === "reject" ? "danger" : "primary"}
              loading={submitting}
              onClick={(event) => void submit(event)}
            >
              确认
            </Button>
          </div>
        }
      >
        <form className="web-form" onSubmit={submit}>
          {error ? (
            <p className="web-field__error" role="alert">
              {error}
            </p>
          ) : null}
          {target ? (
            <p className="web-muted">
              {target.item.requestedName} · UID {target.item.requestedMid} · 来自{" "}
              {target.item.applicantEmail}
            </p>
          ) : null}
          {target?.action === "approve" ? (
            <Field
              label="关联本机主播 UID"
              htmlFor="review-canonical"
              hint="留空使用申请中的 UID；若本机已有同主播，可填已有 UID 以合并"
            >
              <TextInput
                id="review-canonical"
                inputMode="numeric"
                value={canonical}
                onChange={(event) => setCanonical(event.target.value)}
              />
            </Field>
          ) : null}
          <Field label="审核意见" htmlFor="review-message" hint="会通过通知告知申请人">
            <TextArea
              id="review-message"
              rows={3}
              value={message}
              onChange={(event) => setMessage(event.target.value)}
            />
          </Field>
        </form>
      </Modal>
    </div>
  );
}
