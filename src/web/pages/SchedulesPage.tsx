/**
 * 日程页。
 *
 * 两套视图款式（对齐桌面客户端）：
 * - `timeline` 时间线：纵向 24 小时刻度 + 每天一列，日程按起止时间绝对定位，重叠自动分道；
 * - `grid` 日历网格：每天一列，日程以卡片纵向堆叠，适合快速浏览「这天有什么」。
 *
 * 数据仍来自 `sync.bootstrap.schedules`（服务端按订阅 + 授权过滤），只有「已授权给当前用户」
 * 且 `sourceKind === "manual"` 的日程可编辑/删除（其余由抓取或周表生成，服务端只读）。
 */

import { useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from "react";
import {
  Badge,
  Button,
  EmptyState,
  ErrorState,
  Field,
  Modal,
  Select,
  Skeleton,
  TextArea,
  TextInput,
} from "../components/ui";
import {
  createSchedule,
  deleteSchedule,
  friendlyError,
  updateSchedule,
} from "../lib/api";
import { formatDayLabel, formatTime, fromDateTimeLocal, localDayKey, toDateTimeLocal } from "../lib/format";
import { useSession } from "../lib/session";
import { useSync } from "../lib/useSync";
import { useToast } from "../lib/toast";
import type { Schedule } from "../lib/types";

/** 时间线视图里一小时的像素高度。 */
const HOUR_HEIGHT = 54;
/** 两套视图都按周显示：一周 7 天，翻页步长也是一周。 */
const VIEW_DAYS = 7;
const VIEW_STORAGE_KEY = "oshical.web.scheduleView";

type ViewMode = "timeline" | "grid";

interface FormState {
  streamerId: string;
  title: string;
  startAt: string;
  endAt: string;
  roomUrl: string;
  participants: string;
}

interface TimelineBlock {
  schedule: Schedule;
  top: number;
  height: number;
  /** 与其它日程重叠时的泳道序号。 */
  lane: number;
  /** 当天同时段的总泳道数。 */
  lanes: number;
}

const EMPTY_FORM: FormState = {
  streamerId: "",
  title: "",
  startAt: "",
  endAt: "",
  roomUrl: "",
  participants: "",
};

function readViewMode(): ViewMode {
  try {
    return window.localStorage.getItem(VIEW_STORAGE_KEY) === "grid" ? "grid" : "timeline";
  } catch {
    return "timeline";
  }
}

/** 本地时间的「当天第几分钟」，跨天日程按当天边界裁剪。 */
function dayMinutes(value: string): number | null {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return null;
  return date.getHours() * 60 + date.getMinutes();
}

function layoutTimeline(items: Schedule[]): { blocks: TimelineBlock[]; lanes: number } {
  const parsed = items
    .map((schedule) => {
      const start = dayMinutes(schedule.startAt);
      if (start === null) return null;
      const rawEnd = schedule.endAt ? dayMinutes(schedule.endAt) : null;
      const end = rawEnd !== null && rawEnd > start ? rawEnd : Math.min(24 * 60, start + 60);
      return { schedule, start, end: Math.min(24 * 60, end) };
    })
    .filter((item): item is { schedule: Schedule; start: number; end: number } => item !== null)
    .sort((a, b) => a.start - b.start || a.end - b.end);

  const laneEnds: number[] = [];
  const placed = parsed.map((item) => {
    let lane = laneEnds.findIndex((end) => end <= item.start);
    if (lane === -1) {
      lane = laneEnds.length;
      laneEnds.push(item.end);
    } else {
      laneEnds[lane] = item.end;
    }
    return { ...item, lane };
  });

  const lanes = Math.max(1, laneEnds.length);
  return {
    lanes,
    blocks: placed.map((item) => ({
      schedule: item.schedule,
      top: (item.start / 60) * HOUR_HEIGHT,
      height: Math.max(26, ((item.end - item.start) / 60) * HOUR_HEIGHT - 3),
      lane: item.lane,
      lanes,
    })),
  };
}

function TimelineIcon(): ReactNode {
  return (
    <svg width="15" height="15" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      <path
        d="M2 3.5h12M2 8h12M2 12.5h12"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
      />
      <circle cx="5" cy="3.5" r="1.6" fill="currentColor" />
      <circle cx="10.5" cy="8" r="1.6" fill="currentColor" />
      <circle cx="6.5" cy="12.5" r="1.6" fill="currentColor" />
    </svg>
  );
}

function GridIcon(): ReactNode {
  return (
    <svg width="15" height="15" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      <rect x="2" y="2.6" width="4.6" height="10.8" rx="1.2" stroke="currentColor" strokeWidth="1.3" fill="none" />
      <rect x="9.4" y="2.6" width="4.6" height="10.8" rx="1.2" stroke="currentColor" strokeWidth="1.3" fill="none" />
    </svg>
  );
}

export function SchedulesPage(): ReactNode {
  const sync = useSync();
  const toast = useToast();
  const { user } = useSession();
  const isAdmin = user?.role === "admin";
  const [modalOpen, setModalOpen] = useState(false);
  const [editing, setEditing] = useState<Schedule | null>(null);
  const [form, setForm] = useState<FormState>(EMPTY_FORM);
  const [formError, setFormError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<number | null>(null);
  const [viewMode, setViewMode] = useState<ViewMode>(readViewMode);
  const [dayOffset, setDayOffset] = useState(0);
  const [nowMinutes, setNowMinutes] = useState(() => {
    const now = new Date();
    return now.getHours() * 60 + now.getMinutes();
  });

  useEffect(() => {
    try {
      window.localStorage.setItem(VIEW_STORAGE_KEY, viewMode);
    } catch {
      // 隐私模式下写入失败不影响本次会话内的切换
    }
  }, [viewMode]);

  useEffect(() => {
    const timer = window.setInterval(() => {
      const now = new Date();
      setNowMinutes(now.getHours() * 60 + now.getMinutes());
    }, 60_000);
    return () => window.clearInterval(timer);
  }, []);

  const managed = useMemo(
    () => (sync.bootstrap?.managedStreamers ?? []).filter((item) => item.active),
    [sync.bootstrap],
  );
  /**
   * 可写主播：管理员对目录内全部主播可写（服务端 `require_manage_streamer` 对管理员
   * 直接放行），普通用户只看自己被授权的那些。
   */
  const writableStreamers = useMemo(() => {
    if (isAdmin) {
      return (sync.bootstrap?.catalog ?? []).map((entry) => ({
        streamerId: entry.streamerId,
        name: entry.name,
      }));
    }
    return managed.map((item) => ({ streamerId: item.streamerId, name: item.name }));
  }, [isAdmin, managed, sync.bootstrap]);

  const writableIds = useMemo(
    () => new Set(writableStreamers.map((item) => item.streamerId)),
    [writableStreamers],
  );

  const spanStart = useMemo(() => {
    const now = new Date();
    const start = new Date(now.getFullYear(), now.getMonth(), now.getDate());
    start.setDate(start.getDate() + dayOffset);
    return start;
  }, [dayOffset]);

  const spanDays = useMemo(
    () =>
      Array.from({ length: VIEW_DAYS }, (_, index) => {
        const date = new Date(spanStart);
        date.setDate(date.getDate() + index);
        return { date, key: localDayKey(date) };
      }),
    [spanStart],
  );

  /** 本周每天的日程，按开始时间升序。 */
  const buckets = useMemo(() => {
    const map = new Map<string, Schedule[]>();
    for (const day of spanDays) map.set(day.key, []);
    for (const item of sync.bootstrap?.schedules ?? []) {
      const start = Date.parse(item.startAt);
      if (Number.isNaN(start)) continue;
      const list = map.get(localDayKey(item.startAt));
      if (list) list.push(item);
    }
    for (const list of map.values()) {
      list.sort((a, b) => a.startAt.localeCompare(b.startAt));
    }
    return map;
  }, [spanDays, sync.bootstrap]);

  const totalVisible = useMemo(
    () => Array.from(buckets.values()).reduce((sum, list) => sum + list.length, 0),
    [buckets],
  );

  const todayKey = localDayKey(new Date());
  const rangeLabel = `${formatDayLabel(spanDays[0].date)} – ${formatDayLabel(
    spanDays[spanDays.length - 1].date,
  )}`;

  /**
   * 时间线的初始滚动位置：本周有「今天」时滚到当前时刻稍上方，否则滚到本周第一场日程，
   * 避免一进来看到凌晨 00:00 那片空白。
   */
  const timelineScrollRef = useRef<HTMLDivElement>(null);
  const scrollKeyRef = useRef("");

  useEffect(() => {
    if (viewMode !== "timeline") return;
    const container = timelineScrollRef.current;
    if (!container) return;
    const key = `${dayOffset}`;
    if (scrollKeyRef.current === key) return;
    scrollKeyRef.current = key;

    const now = new Date();
    const nowMinute = now.getHours() * 60 + now.getMinutes();
    const hasToday = spanDays.some((day) => day.key === todayKey);
    let anchorMinute = nowMinute - 90;
    if (!hasToday) {
      const firstStart = Array.from(buckets.values())
        .flat()
        .map((item) => dayMinutes(item.startAt))
        .filter((value): value is number => value !== null)
        .sort((a, b) => a - b)[0];
      anchorMinute = firstStart === undefined ? 8 * 60 : firstStart - 30;
    }
    const top = (Math.max(0, anchorMinute) / 60) * HOUR_HEIGHT;
    container.scrollTop = Math.max(0, top);
  }, [buckets, dayOffset, spanDays, todayKey, viewMode]);

  const openCreate = () => {
    setEditing(null);
    setForm({
      ...EMPTY_FORM,
      streamerId:
        writableStreamers.length > 0 ? String(writableStreamers[0].streamerId) : "",
      startAt: toDateTimeLocal(new Date().toISOString()),
    });
    setFormError(null);
    setModalOpen(true);
  };

  const openEdit = (schedule: Schedule) => {
    setEditing(schedule);
    setForm({
      streamerId: String(schedule.streamerId),
      title: schedule.title,
      startAt: toDateTimeLocal(schedule.startAt),
      endAt: toDateTimeLocal(schedule.endAt),
      roomUrl: schedule.roomUrl ?? "",
      participants: schedule.participants.join("、"),
    });
    setFormError(null);
    setModalOpen(true);
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setFormError(null);
    const startAt = fromDateTimeLocal(form.startAt);
    if (!startAt) {
      setFormError("请选择开始时间");
      return;
    }
    const endAt = form.endAt ? fromDateTimeLocal(form.endAt) : null;
    if (form.endAt && !endAt) {
      setFormError("结束时间格式不正确");
      return;
    }
    setSubmitting(true);
    try {
      if (editing) {
        await updateSchedule(editing.id, {
          title: form.title.trim(),
          startAt,
          endAt,
          roomUrl: form.roomUrl.trim() ? form.roomUrl.trim() : null,
        });
        toast.success("日程已更新");
      } else {
        const streamerId = Number.parseInt(form.streamerId, 10);
        if (!Number.isFinite(streamerId)) {
          setFormError("请选择主播");
          setSubmitting(false);
          return;
        }
        await createSchedule({
          streamerId,
          title: form.title.trim(),
          startAt,
          endAt,
          sourceKind: "manual",
          roomUrl: form.roomUrl.trim() ? form.roomUrl.trim() : null,
          participants: form.participants
            .split(/[、,，\s]+/)
            .map((value) => value.trim())
            .filter(Boolean),
        });
        toast.success("日程已创建");
      }
      setModalOpen(false);
      await sync.reload();
    } catch (cause) {
      setFormError(friendlyError(cause));
    } finally {
      setSubmitting(false);
    }
  };

  const remove = async (schedule: Schedule) => {
    setPendingDelete(schedule.id);
    try {
      await deleteSchedule(schedule.id);
      toast.success("日程已删除");
      await sync.reload();
    } catch (cause) {
      toast.error(friendlyError(cause));
    } finally {
      setPendingDelete(null);
    }
  };

  if (sync.error && !sync.bootstrap) {
    return <ErrorState error={sync.error} onRetry={() => void sync.reload()} />;
  }
  if (!sync.bootstrap) return <Skeleton lines={6} />;

  const isWritable = (item: Schedule) =>
    writableIds.has(item.streamerId) && item.sourceKind === "manual";

  /** 跨天日程（23:30 → 次日 01:00）在卡片上标一下「次日」。 */
  const endsNextDay = (item: Schedule) => {
    if (!item.endAt) return false;
    const start = new Date(item.startAt);
    const end = new Date(item.endAt);
    return !Number.isNaN(start.getTime()) && !Number.isNaN(end.getTime()) && start.getDate() !== end.getDate();
  };

  const renderBadges = (item: Schedule) => (
    <>
      {item.cancelled ? <Badge tone="danger">已取消</Badge> : null}
      {item.sourceChanged ? <Badge tone="warn">来源有更新</Badge> : null}
      {item.manualLocked ? <Badge tone="info">已锁定</Badge> : null}
    </>
  );

  const renderActions = (item: Schedule) =>
    isWritable(item) ? (
      <div className="web-schedule__actions">
        <Button size="sm" variant="subtle" onClick={() => openEdit(item)}>
          编辑
        </Button>
        <Button
          size="sm"
          variant="danger"
          loading={pendingDelete === item.id}
          onClick={() => void remove(item)}
        >
          删除
        </Button>
      </div>
    ) : null;

  const renderGridCard = (item: Schedule) => (
    <article
      key={item.id}
      className={`web-cal-card${item.cancelled ? " is-cancelled" : ""}`}
      aria-label={`${item.title}，${formatTime(item.startAt)}`}
    >
      <div className="web-cal-card__head">
        <span className="web-cal-card__time">{formatTime(item.startAt)}</span>
        {item.endAt ? (
          <span className="web-cal-card__time is-end">
            {formatTime(item.endAt)}
            {endsNextDay(item) ? <span className="web-cal-card__nextday">次日</span> : null}
          </span>
        ) : null}
        {renderBadges(item)}
      </div>
      <p className="web-cal-card__title" title={item.title}>
        {item.title}
      </p>
      <p className="web-cal-card__meta" title={`${item.streamerName} · UID ${item.streamerId}`}>
        {item.streamerName}
      </p>
      <div className="web-cal-card__foot">
        <div className="web-cal-card__links">
          {item.roomUrl ? (
            <a className="web-link" href={item.roomUrl} target="_blank" rel="noreferrer">
              直播间
            </a>
          ) : null}
        </div>
        <div className="web-cal-card__actions">{renderActions(item)}</div>
      </div>
    </article>
  );

  const renderTimelineView = () => (
    <div className="web-timeline" role="group" aria-label="日程时间线">
      <div className="web-timeline__scroll" ref={timelineScrollRef}>
        <div className="web-timeline__body" style={{ ["--hour-height" as string]: `${HOUR_HEIGHT}px` }}>
          <div className="web-timeline__corner" aria-hidden="true" />
          {spanDays.map((day) => {
            const label = formatDayLabel(day.date);
            const [monthDay, weekday] = label.split(" ");
            return (
              <div
                key={`head-${day.key}`}
                className={`web-timeline__head${day.key === todayKey ? " is-today" : ""}`}
              >
                <span className="web-timeline__head-weekday">{weekday}</span>
                <span className="web-timeline__head-date">{monthDay}</span>
              </div>
            );
          })}

          <div className="web-timeline__gutter" aria-hidden="true">
            {Array.from({ length: 24 }, (_, hour) => (
              <span key={hour} className="web-timeline__hour">
                {String(hour).padStart(2, "0")}:00
              </span>
            ))}
          </div>

          {spanDays.map((day) => {
            const items = buckets.get(day.key) ?? [];
            const { blocks, lanes } = layoutTimeline(items);
            const isToday = day.key === todayKey;
            return (
              <div
                key={`track-${day.key}`}
                className={`web-timeline__track${isToday ? " is-today" : ""}`}
              >
                {Array.from({ length: 24 }, (_, hour) => (
                  <span key={hour} className="web-timeline__slot" />
                ))}
                {blocks.map((block) => {
                  const width = 100 / Math.max(1, Math.min(lanes, 3));
                  return (
                    <button
                      key={block.schedule.id}
                      type="button"
                      className={`web-timeline__block${
                        block.schedule.cancelled ? " is-cancelled" : ""
                      }`}
                      style={{
                        top: `${block.top}px`,
                        height: `${block.height}px`,
                        left: `${(block.lane % 3) * width}%`,
                        width: `calc(${width}% - 4px)`,
                      }}
                      onClick={() => {
                        if (isWritable(block.schedule)) openEdit(block.schedule);
                      }}
                      title={`${formatTime(block.schedule.startAt)} ${block.schedule.title} · ${
                        block.schedule.streamerName
                      }`}
                    >
                      <span className="web-timeline__block-time">
                        {formatTime(block.schedule.startAt)}
                      </span>
                      {block.height >= 38 ? (
                        <span className="web-timeline__block-title">{block.schedule.title}</span>
                      ) : null}
                      {block.height >= 66 ? (
                        <span className="web-timeline__block-meta">{block.schedule.streamerName}</span>
                      ) : null}
                    </button>
                  );
                })}
                {isToday ? (
                  <span
                    className="web-timeline__now"
                    style={{ top: `${(nowMinutes / 60) * HOUR_HEIGHT}px` }}
                    aria-hidden="true"
                  />
                ) : null}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );

  const renderGridView = () => (
    <div className="web-cal" role="group" aria-label="日程日历网格">
      {spanDays.map((day) => {
        const items = buckets.get(day.key) ?? [];
        const label = formatDayLabel(day.date);
        const [monthDay, weekday] = label.split(" ");
        return (
          <section
            key={day.key}
            className={`web-cal__col${day.key === todayKey ? " is-today" : ""}`}
          >
            <header className="web-cal__head">
              <span className="web-cal__weekday">{weekday}</span>
              <span className="web-cal__date">{monthDay}</span>
              {day.key === todayKey ? <Badge tone="info">今天</Badge> : null}
            </header>
            <div className="web-cal__body">
              {items.length === 0 ? (
                <p className="web-cal__empty">—</p>
              ) : (
                items.map((item) => renderGridCard(item))
              )}
            </div>
          </section>
        );
      })}
    </div>
  );

  return (
    <div className="web-stack">
      <div className="web-toolbar">
        <div className="web-inline">
          <div className="web-segmented" role="group" aria-label="视图款式">
            <button
              type="button"
              className={`web-segmented__item${viewMode === "timeline" ? " is-active" : ""}`}
              aria-pressed={viewMode === "timeline"}
              title="时间线：按小时定位"
              onClick={() => setViewMode("timeline")}
            >
              <TimelineIcon />
              时间线
            </button>
            <button
              type="button"
              className={`web-segmented__item${viewMode === "grid" ? " is-active" : ""}`}
              aria-pressed={viewMode === "grid"}
              title="日历网格：按天堆叠"
              onClick={() => setViewMode("grid")}
            >
              <GridIcon />
              网格
            </button>
          </div>
          <div className="web-inline">
            <Button size="sm" variant="subtle" onClick={() => setDayOffset((value) => value - VIEW_DAYS)}>
              上一周
            </Button>
            <Button
              size="sm"
              variant="subtle"
              onClick={() => setDayOffset(0)}
              disabled={dayOffset === 0}
            >
              回到本周
            </Button>
            <Button size="sm" variant="subtle" onClick={() => setDayOffset((value) => value + VIEW_DAYS)}>
              下一周
            </Button>
          </div>
        </div>
        <div className="web-inline web-inline--end">
          <span className="web-toolbar__meta">
            {rangeLabel} · {totalVisible} 场 · 可写主播 {writableStreamers.length} 位
          </span>
          <Button
            variant="primary"
            onClick={openCreate}
            disabled={writableStreamers.length === 0}
          >
            新建日程
          </Button>
        </div>
      </div>

      {writableStreamers.length === 0 ? (
        <p className="web-form__notice" role="status">
          {isAdmin
            ? "主播目录还是空的。先到「主播目录」按 B 站 UID 上架主播，然后就能维护它们的日程。"
            : "你还没有任何主播的日程写入授权。可在「主播申请」提交申请，审核通过后即可编辑该主播日程。"}
        </p>
      ) : null}

      {totalVisible === 0 ? (
        <EmptyState
          title="这一周没有日程"
          description="订阅主播的日程会出现在这里；也可以切到上一周/下一周查看。"
        />
      ) : viewMode === "timeline" ? (
        renderTimelineView()
      ) : (
        renderGridView()
      )}

      <Modal
        open={modalOpen}
        title={editing ? "编辑日程" : "新建日程"}
        onClose={() => setModalOpen(false)}
        footer={
          <div className="web-inline web-inline--end">
            <Button variant="subtle" onClick={() => setModalOpen(false)}>
              取消
            </Button>
            <Button variant="primary" loading={submitting} onClick={(event) => void submit(event)}>
              {editing ? "保存" : "创建"}
            </Button>
          </div>
        }
      >
        <form className="web-form" onSubmit={submit}>
          {formError ? (
            <p className="web-field__error" role="alert">
              {formError}
            </p>
          ) : null}
          {editing ? (
            <Field label="主播" htmlFor="schedule-streamer">
              <TextInput id="schedule-streamer" value={editing.streamerName} readOnly />
            </Field>
          ) : (
            <Field
              label="主播"
              htmlFor="schedule-streamer"
              required
              hint={isAdmin ? "目录内全部主播" : "仅列出已授权给你的主播"}
            >
              <Select
                id="schedule-streamer"
                value={form.streamerId}
                onChange={(event) => setForm({ ...form, streamerId: event.target.value })}
              >
                {writableStreamers.map((item) => (
                  <option key={item.streamerId} value={item.streamerId}>
                    {item.name}
                  </option>
                ))}
              </Select>
            </Field>
          )}
          <Field label="标题" htmlFor="schedule-title" required>
            <TextInput
              id="schedule-title"
              value={form.title}
              onChange={(event) => setForm({ ...form, title: event.target.value })}
              placeholder="例如：周五歌回"
              required
            />
          </Field>
          <div className="web-form__row">
            <Field label="开始时间" htmlFor="schedule-start" required>
              <TextInput
                id="schedule-start"
                type="datetime-local"
                value={form.startAt}
                onChange={(event) => setForm({ ...form, startAt: event.target.value })}
                required
              />
            </Field>
            <Field label="结束时间" htmlFor="schedule-end" hint="留空表示未定">
              <TextInput
                id="schedule-end"
                type="datetime-local"
                value={form.endAt}
                onChange={(event) => setForm({ ...form, endAt: event.target.value })}
              />
            </Field>
          </div>
          <Field label="直播间地址" htmlFor="schedule-room" hint="可留空">
            <TextInput
              id="schedule-room"
              value={form.roomUrl}
              onChange={(event) => setForm({ ...form, roomUrl: event.target.value })}
              placeholder="https://live.bilibili.com/..."
            />
          </Field>
          <Field label="参与人" htmlFor="schedule-participants" hint="用顿号、逗号或空格分隔">
            <TextArea
              id="schedule-participants"
              value={form.participants}
              onChange={(event) => setForm({ ...form, participants: event.target.value })}
              rows={2}
            />
          </Field>
        </form>
      </Modal>
    </div>
  );
}
