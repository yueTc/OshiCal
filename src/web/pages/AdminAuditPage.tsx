/**
 * 管理端 · 审计：按条件检索审计事件，校验哈希链完整性并创建检查点。
 *
 * 审计接口用 `beforeSeq` 做游标（seq 倒序更早的记录），因此分页用「加载更早」按钮，
 * 而不是页码。
 */

import { useState, type ReactNode } from "react";
import {
  Badge,
  Button,
  DataTable,
  ErrorState,
  Field,
  Skeleton,
  TextInput,
  type Column,
} from "../components/ui";
import {
  adminCreateAuditCheckpoint,
  adminListAudit,
  adminVerifyAudit,
  friendlyError,
} from "../lib/api";
import { formatDateTime, truncate } from "../lib/format";
import { useResource } from "../lib/useResource";
import { useToast } from "../lib/toast";
import type { AuditCheckpointView, AuditEventView, AuditVerificationResult } from "../lib/types";

const LIMIT = 50;

export function AdminAuditPage(): ReactNode {
  const toast = useToast();
  const [action, setAction] = useState("");
  const [actorUserId, setActorUserId] = useState("");
  const [entityType, setEntityType] = useState("");
  const [entityId, setEntityId] = useState("");
  const [streamerId, setStreamerId] = useState("");
  const [beforeSeq, setBeforeSeq] = useState("");
  const [tick, setTick] = useState(0);
  const [verification, setVerification] = useState<AuditVerificationResult | null>(null);
  const [checkpoint, setCheckpoint] = useState<AuditCheckpointView | null>(null);
  const [verifying, setVerifying] = useState(false);
  const [checkpointing, setCheckpointing] = useState(false);

  const numeric = (value: string): number | undefined => {
    const parsed = Number.parseInt(value, 10);
    return Number.isFinite(parsed) ? parsed : undefined;
  };

  // 审计接口返回裸数组，分页靠 beforeSeq 游标（没有 total）。
  const list = useResource<AuditEventView[]>(
    () =>
      adminListAudit({
        action: action.trim() || undefined,
        actorUserId: numeric(actorUserId),
        entityType: entityType.trim() || undefined,
        entityId: entityId.trim() || undefined,
        streamerId: numeric(streamerId),
        beforeSeq: numeric(beforeSeq),
        limit: LIMIT,
      }),
    [action, actorUserId, entityType, entityId, streamerId, beforeSeq, tick],
  );

  const verify = async () => {
    setVerifying(true);
    setVerification(null);
    try {
      const result = await adminVerifyAudit({ fromSeq: numeric(beforeSeq) });
      setVerification(result);
      if (result.ok) toast.success(`链完整，已校验 ${result.checked} 条`);
      else toast.error(`发现断链，首个异常 seq=${result.firstBadSeq ?? "?"}`);
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setVerifying(false);
    }
  };

  const makeCheckpoint = async () => {
    setCheckpointing(true);
    try {
      const result = await adminCreateAuditCheckpoint();
      setCheckpoint(result);
      toast.success(`检查点已创建，seq=${result.chainSeq}`);
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setCheckpointing(false);
    }
  };

  const rows = list.data ?? [];
  const oldestSeq = rows.length > 0 ? rows[rows.length - 1].chainSeq : null;

  const columns: Array<Column<AuditEventView>> = [
    { key: "seq", header: "seq", render: (item) => item.chainSeq, width: "80px" },
    {
      key: "action",
      header: "操作",
      render: (item) => (
        <div>
          <div className="web-inline">
            <strong>{item.action}</strong>
            <Badge tone="muted">{item.entityType}</Badge>
            {item.entityId ? <span className="web-muted">#{item.entityId}</span> : null}
          </div>
          <div className="web-muted">
            {item.actorEmail ?? "-"} {item.actorRole ? `· ${item.actorRole}` : ""}
          </div>
        </div>
      ),
    },
    {
      key: "hash",
      header: "哈希",
      render: (item) => (
        <div className="web-mono web-muted">
          <div title={item.eventHash}>{truncate(item.eventHash, 16)}</div>
          {item.prevHash ? <div title={item.prevHash}>↑ {truncate(item.prevHash, 16)}</div> : null}
        </div>
      ),
      width: "190px",
    },
    {
      key: "created",
      header: "时间",
      render: (item) => formatDateTime(item.createdAt),
      width: "170px",
    },
  ];

  return (
    <div className="web-stack">
      <div className="web-toolbar web-toolbar--filters">
        <Field label="操作" htmlFor="audit-action">
          <TextInput
            id="audit-action"
            placeholder="如 schedule.update"
            value={action}
            onChange={(event) => setAction(event.target.value)}
          />
        </Field>
        <Field label="操作者 ID" htmlFor="audit-actor">
          <TextInput
            id="audit-actor"
            inputMode="numeric"
            value={actorUserId}
            onChange={(event) => setActorUserId(event.target.value)}
          />
        </Field>
        <Field label="实体类型" htmlFor="audit-entity">
          <TextInput
            id="audit-entity"
            placeholder="如 schedule"
            value={entityType}
            onChange={(event) => setEntityType(event.target.value)}
          />
        </Field>
        <Field label="实体 ID" htmlFor="audit-entity-id">
          <TextInput
            id="audit-entity-id"
            value={entityId}
            onChange={(event) => setEntityId(event.target.value)}
          />
        </Field>
        <Field label="主播 ID" htmlFor="audit-streamer">
          <TextInput
            id="audit-streamer"
            inputMode="numeric"
            value={streamerId}
            onChange={(event) => setStreamerId(event.target.value)}
          />
        </Field>
        <Field label="起始 seq" htmlFor="audit-before" hint="只看该 seq 之前的记录">
          <TextInput
            id="audit-before"
            inputMode="numeric"
            value={beforeSeq}
            onChange={(event) => setBeforeSeq(event.target.value)}
          />
        </Field>
      </div>

      <div className="web-toolbar">
        <div className="web-inline">
          <Button variant="primary" loading={verifying} onClick={() => void verify()}>
            校验审计链
          </Button>
          <Button variant="subtle" loading={checkpointing} onClick={() => void makeCheckpoint()}>
            创建检查点
          </Button>
          <Button variant="ghost" onClick={() => setTick((value) => value + 1)}>
            刷新
          </Button>
        </div>
        <div className="web-inline">
          {verification ? (
            <Badge tone={verification.ok ? "ok" : "danger"}>
              {verification.ok
                ? `链完整 · 已校验 ${verification.checked} 条（${verification.fromSeq}-${verification.toSeq}）`
                : `断链于 seq ${verification.firstBadSeq ?? "?"}`}
            </Badge>
          ) : null}
          {checkpoint ? (
            <Badge tone="info">
              检查点 seq {checkpoint.chainSeq} · key {truncate(checkpoint.keyId, 12)}
            </Badge>
          ) : null}
        </div>
      </div>

      {list.loading ? <Skeleton lines={6} /> : null}
      {list.error ? <ErrorState error={list.error} onRetry={() => void list.reload()} /> : null}
      {!list.loading && !list.error && list.data ? (
        <>
          <DataTable
            columns={columns}
            rows={rows}
            rowKey={(item) => item.id}
            caption={`当前 ${rows.length} 条 · 每次最多 ${LIMIT} 条`}
          />
          {rows.length >= LIMIT && oldestSeq !== null ? (
            <div className="web-inline web-inline--end">
              <Button variant="subtle" onClick={() => setBeforeSeq(String(oldestSeq))}>
                加载更早的记录
              </Button>
              {beforeSeq ? (
                <Button variant="ghost" onClick={() => setBeforeSeq("")}>
                  回到最新
                </Button>
              ) : null}
            </div>
          ) : null}
        </>
      ) : null}
    </div>
  );
}
