// /app/flow: やること。工程の順・期限の順で並べて、HubSpot や案件管理・CRM の該当ページへ飛ぶ。
// 一覧は読むだけ。下書きのある行（has_draft）は「下書きを見る」で開き、書く・送るのは中のボタンを人が押したときだけ。
//
// - 1-1 がまだ無い・404・enabled=false のときは「まだ動いていません」と出す（エラーの画面にしない）。
// - 1 周目がまだ終わっていない（as_of が空）ときは「まだ 1 回も確かめていません」だけを出す
//   （0 件とも、古い内容とも見せない）。
// - 「やること 0 件」と「読めなかった」は別々の文面・別々の見た目で出す。
// - 開いている間は 2 分おきに読み直す。タブが隠れている間は読まない。
//   読み直しが 1 回失敗しても、出ていた一覧は残して「読み直せませんでした」を上に足す。
// - テスターでない人が直接開いたときは、proactive と同じ文面を出す（API が 403 で返す）。
// - 見本（?mode=fixture）も、テスターか管理者のときだけ出す。
import { lazy, Suspense, useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import {
  apiGet,
  apiPost,
  ApiHttpError,
  AuthRequiredError,
  type ApiError,
} from "../../api/client";
import { AppShell } from "../../shell";
import { useNav } from "../../shell/useNav";
import { formatDateJst, formatDateTimeJst } from "../job-copy/format";
import { OutLink } from "../job-copy/Pressable";
import { dealRecordsUrl, parseDealId } from "./dealRecordsUrl";
import { buildFixtureResponse } from "./fixture";
import { Watch } from "./Watch";
import {
  assigneeState,
  bucketOf,
  foldTasks,
  groupCarried,
  groupTasks,
  isOverdue,
  summarize,
  todayJst,
  unassignedOnly,
  type TaskFold,
  type TaskGroup,
} from "./flowModel";
import type { FlowTask } from "../../generated/FlowTask";
import type { FlowTasksResponse } from "../../generated/FlowTasksResponse";

/** 開いている間の読み直し間隔。 */
const REFRESH_MS = 120_000;

/** 下書きは、行を開いたときだけ読み込む。 */
const DraftPanel = lazy(() =>
  import("./DraftPanel").then((module) => ({ default: module.DraftPanel })),
);

/** 案件の記録（?records=取引ID）。開いたときだけ読み込む。 */
const DealRecords = lazy(() =>
  import("./DealRecords").then((module) => ({ default: module.DealRecords })),
);

/**
 * 仮: 全体の行数がこの数までなら、畳んだ工程も全部開く（少ないときは畳む意味がないため）。
 * これより多いときは、期限を過ぎた行・今日の行がある工程だけ開く。
 */
const SMALL_LIST_ROWS = 20;

const NOT_RUNNING_NO_API =
  "まだ動いていません。やることを作る処理がまだ入っていないため、何も表示できません。";
const NOT_RUNNING_DISABLED =
  "まだ動いていません。設定で止まっているため、やることは作っていません。";
const NOT_CHECKED = "まだ 1 回も確かめていません。";
const TESTER_ONLY = "この画面は、いまは決まった人だけが使えます。";
const FORBIDDEN = "この画面を見る権限がありません。";
const LOGIN_EXPIRED =
  "ログインが切れています。開き直してログインしてください。";
const UNREADABLE =
  "読み込めませんでした。少し待ってから「読み直す」を押してください。";
const REFRESH_FAILED =
  "読み直せませんでした。いま出ているのは、最後に読めた内容です。";
const DONE_FAILED =
  "済みにできませんでした。少し待ってからもう一度押してください。";

type Scope = "me" | "all" | "unassigned";

const SCOPE_LABEL: Record<Scope, string> = {
  me: "自分",
  all: "全員",
  unassigned: "担当が決まっていない",
};

type Phase =
  | { kind: "loading" }
  | { kind: "not-running"; message: string }
  | { kind: "not-checked" }
  | { kind: "blocked"; message: string }
  | { kind: "unreadable"; message: string }
  | { kind: "ready"; data: FlowTasksResponse; scope: Scope };

/** 失敗の切り分け。404 と enabled=false は「まだ動いていません」（エラーにしない）。 */
function classify(error: ApiError): {
  kind: "not-running" | "blocked" | "unreadable";
  message: string;
} {
  if (error instanceof AuthRequiredError) {
    return { kind: "blocked", message: LOGIN_EXPIRED };
  }
  if (error instanceof ApiHttpError) {
    if (error.status === 404) {
      return { kind: "not-running", message: NOT_RUNNING_NO_API };
    }
    // 1-1 の API は 403 の本文の `error` に種類を入れて返す。
    const body = error.body as { error?: unknown } | null | undefined;
    if (body?.error === "consulting_tester_only") {
      return { kind: "blocked", message: TESTER_ONLY };
    }
    if (error.status === 403) return { kind: "blocked", message: FORBIDDEN };
  }
  return { kind: "unreadable", message: UNREADABLE };
}

/** 「済み」が失敗したときの文面。API が理由を返していれば、その理由を出す。 */
function doneErrorText(error: ApiError): string {
  if (error instanceof ApiHttpError) {
    const body = error.body as { message?: unknown } | null | undefined;
    if (typeof body?.message === "string" && body.message !== "") {
      return body.message;
    }
  }
  return DONE_FAILED;
}

function assigneeText(task: FlowTask): string {
  return task.assignee_name ?? task.assignee_email ?? "担当なし";
}

/** `app_url` の行き先に合わせたラベル（案件管理か、それ以外の画面か）。 */
function appLinkLabel(appUrl: string): string {
  return appUrl.startsWith("/app/job-copy") ? "案件管理で開く" : "該当ページで開く";
}

function Row({
  task,
  today,
  showAssignee,
  pending,
  inFold = false,
  onDone,
}: {
  task: FlowTask;
  today: string;
  showAssignee: boolean;
  pending: boolean;
  /** たたんだ行を開いた中の 1 件か（字下げして出す） */
  inFold?: boolean;
  onDone: (task: FlowTask) => Promise<void>;
}) {
  const [open, setOpen] = useState(false);
  const draftId = useId();
  const hasDraft = task.has_draft;
  const bucket = bucketOf(task, today);
  const assignee = assigneeState(task);
  const bucketClass =
    bucket === "overdue"
      ? "flow-row flow-row-overdue"
      : bucket === "today"
        ? "flow-row flow-row-today"
        : "flow-row";
  const rowClass = inFold ? `${bucketClass} flow-row-in-fold` : bucketClass;
  const main = (
    <tr className={rowClass}>
      <th scope="row">
        <span className="flow-action">{task.action}</span>
        <small className="flow-rule">{task.junction_label}</small>
        {task.count !== null && (
          <small className="flow-rule">対象 {task.count} 件</small>
        )}
        {hasDraft && (
          <button
            type="button"
            className="jc-button flow-draft-toggle"
            aria-expanded={open}
            aria-controls={open ? draftId : undefined}
            aria-label={`${task.title} の下書きを${open ? "閉じる" : "見る"}`}
            onClick={() => {
              setOpen((value) => !value);
            }}
          >
            {open ? "▾ 下書きを閉じる" : "▸ 下書きを見る"}
          </button>
        )}
      </th>
      <td>
        {task.title}
        {task.meeting_on !== undefined && (
          <small className="flow-rule">
            商談{" "}
            <time dateTime={task.meeting_on}>{formatDateJst(task.meeting_on, "—")}</time>
          </small>
        )}
        {assignee === "fallback" && (
          <span className="flow-mark flow-mark-missing">担当が決まっていない</span>
        )}
        {assignee === "candidate" && (
          <span className="flow-mark flow-mark-candidate">担当は候補</span>
        )}
      </td>
      {showAssignee && <td data-label="担当">{assigneeText(task)}</td>}
      <td data-label="前の工程">{task.step_from}</td>
      <td className="flow-nowrap" data-label="期限">
        <time dateTime={task.due_on}>{formatDateJst(task.due_on, "—")}</time>
        {bucket === "overdue" && (
          <span className="flow-mark flow-mark-overdue">▲ 期限を過ぎた</span>
        )}
        {bucket === "today" && (
          <span className="flow-mark flow-mark-today">◆ 今日</span>
        )}
      </td>
      <td
        className={bucket === "overdue" ? "flow-num" : "flow-num flow-cell-none"}
        data-label="過ぎた日数"
      >
        {task.overdue_days > 0
          ? `${String(task.overdue_days)} 営業日`
          : isOverdue(task, today)
            ? "休みのみ"
            : "—"}
      </td>
      <td>
        <div className="flow-links">
          {task.hubspot_url && (
            <OutLink
              href={task.hubspot_url}
              label="HubSpot で開く"
              name={`${task.title} を HubSpot で開く`}
            />
          )}
          {task.app_url && <a href={task.app_url}>{appLinkLabel(task.app_url)}</a>}
          {task.object_type === "deal" && parseDealId(task.object_id) !== null && (
            <a
              href={dealRecordsUrl(task.object_id)}
              aria-label={`${task.title} の記録を開く`}
            >
              記録を開く
            </a>
          )}
          {!task.hubspot_url && !task.app_url && (
            <span className="flow-none">—</span>
          )}
        </div>
      </td>
      <td className={task.can_mark_done ? undefined : "flow-cell-none"}>
        {task.can_mark_done ? (
          <button
            type="button"
            className="jc-button"
            disabled={pending}
            onClick={() => {
              void onDone(task);
            }}
          >
            済み
          </button>
        ) : (
          <span className="flow-none">—</span>
        )}
      </td>
    </tr>
  );
  if (!hasDraft || !open) return main;
  return (
    <>
      {main}
      <tr id={draftId} className="flow-draft-row">
        <td colSpan={showAssignee ? 8 : 7}>
          <div className="flow-draft-slot">
            <Suspense fallback={<p role="status">読み込み中…</p>}>
              <DraftPanel task={task} />
            </Suspense>
          </div>
        </td>
      </tr>
    </>
  );
}

/** 同じ人・同じ番号の行が多いときの 1 行。押すと、すぐ下に 1 件ずつ並ぶ。 */
function FoldRow({
  fold,
  open,
  showAssignee,
  onToggle,
}: {
  fold: TaskFold;
  open: boolean;
  showAssignee: boolean;
  onToggle: () => void;
}) {
  const first = fold.tasks[0];
  if (first === undefined) return null;
  const dueOn = fold.tasks.reduce((min, t) => (t.due_on < min ? t.due_on : min), first.due_on);
  const longest = Math.max(...fold.tasks.map((t) => t.overdue_days));
  const rowClass =
    fold.overdue > 0
      ? "flow-row flow-fold flow-row-overdue"
      : fold.today > 0
        ? "flow-row flow-fold flow-row-today"
        : "flow-row flow-fold";
  const count = `${String(fold.tasks.length)} 件`;
  const states = fold.tasks.map(assigneeState);
  const missing = states.filter((state) => state === "fallback").length;
  const candidates = states.filter((state) => state === "candidate").length;
  return (
    <tr className={rowClass}>
      <th scope="row">
        <span className="flow-action">{first.action}</span>
        <small className="flow-rule">{first.junction_label}</small>
        <button
          type="button"
          className="jc-button flow-draft-toggle"
          aria-expanded={open}
          aria-label={`${first.junction_label} ${count}を${open ? "閉じる" : "開く"}`}
          onClick={onToggle}
        >
          {open ? `▾ ${count}を閉じる` : `▸ ${count}を開く`}
        </button>
      </th>
      <td>
        <strong>{count}</strong>
        {missing > 0 && (
          <span className="flow-mark flow-mark-missing">
            担当が決まっていない {missing} 件
          </span>
        )}
        {candidates > 0 && (
          <span className="flow-mark flow-mark-candidate">担当は候補 {candidates} 件</span>
        )}
        {fold.nextMeeting !== null && (
          <small className="flow-rule">
            一番近い商談{" "}
            <time dateTime={fold.nextMeeting}>{formatDateJst(fold.nextMeeting, "—")}</time>
          </small>
        )}
      </td>
      {showAssignee && <td data-label="担当">{assigneeText(first)}</td>}
      <td data-label="前の工程">{first.step_from}</td>
      <td data-label="一番早い期限">
        <time dateTime={dueOn}>{formatDateJst(dueOn, "—")}</time>
        {fold.overdue > 0 && (
          <span className="flow-mark flow-mark-overdue">
            ▲ 期限を過ぎた {fold.overdue} 件
          </span>
        )}
        {fold.today > 0 && (
          <span className="flow-mark flow-mark-today">◆ 今日 {fold.today} 件</span>
        )}
      </td>
      <td
        className={longest > 0 ? "flow-num" : "flow-num flow-cell-none"}
        data-label="過ぎた日数"
      >
        {longest > 0 ? `最長 ${String(longest)} 営業日` : "—"}
      </td>
      <td className="flow-cell-none">
        <span className="flow-none">—</span>
      </td>
      <td className="flow-cell-none">
        <span className="flow-none">—</span>
      </td>
    </tr>
  );
}

function Group({
  group,
  today,
  showAssignee,
  openAll,
  pendingKeys,
  onDone,
}: {
  group: TaskGroup;
  today: string;
  showAssignee: boolean;
  openAll: boolean;
  pendingKeys: ReadonlySet<string>;
  onDone: (task: FlowTask) => Promise<void>;
}) {
  // 期限を過ぎた行・今日の行がある工程は最初から開く。人が開いた後はその操作を優先する。
  const [toggled, setToggled] = useState<boolean | null>(null);
  const open = toggled ?? (openAll || group.overdue > 0 || group.today > 0);
  // たたんだ行のうち、人が開いたもの
  const [openFolds, setOpenFolds] = useState<ReadonlySet<string>>(() => new Set());
  const toggleFold = (key: string): void => {
    setOpenFolds((previous) => {
      const next = new Set(previous);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  };
  const row = (task: FlowTask, inFold: boolean) => (
    <Row
      key={task.key}
      task={task}
      today={today}
      showAssignee={showAssignee}
      pending={pendingKeys.has(task.key)}
      inFold={inFold}
      onDone={onDone}
    />
  );
  return (
    <details
      className="flow-group"
      open={open}
      onToggle={(event) => {
        setToggled(event.currentTarget.open);
      }}
    >
      <summary className="flow-group-head">
        <span className="flow-stage">{group.label}</span>
        <span className="flow-count">{group.tasks.length} 件</span>
        {group.overdue > 0 && (
          <span className="flow-mark flow-mark-overdue">
            ▲ 期限を過ぎた {group.overdue} 件
          </span>
        )}
        {group.today > 0 && (
          <span className="flow-mark flow-mark-today">◆ 今日 {group.today} 件</span>
        )}
      </summary>
      <div className="flow-scroll">
        <table className="flow-table flow-task-table">
          <thead>
            <tr>
              <th scope="col">やること</th>
              <th scope="col">取引名</th>
              {showAssignee && <th scope="col">担当</th>}
              <th scope="col">前の工程</th>
              <th scope="col">期限</th>
              <th scope="col">過ぎた日数</th>
              <th scope="col">開く</th>
              <th scope="col">済み</th>
            </tr>
          </thead>
          <tbody>
            {foldTasks(group.tasks, today).flatMap((line) => {
              if (line.kind === "task") return [row(line.task, false)];
              const { fold } = line;
              const opened = openFolds.has(fold.key);
              return [
                <FoldRow
                  key={`fold:${fold.key}`}
                  fold={fold}
                  open={opened}
                  showAssignee={showAssignee}
                  onToggle={() => {
                    toggleFold(fold.key);
                  }}
                />,
                ...(opened ? fold.tasks.map((task) => row(task, true)) : []),
              ];
            })}
          </tbody>
        </table>
      </div>
    </details>
  );
}

/** 動かし始める前から残っているもの（決まりごと・担当ごとに 1 行。開けば中が見られる） */
function Carried({
  carried,
  today,
  showAssignee,
  pendingKeys,
  onDone,
}: {
  carried: readonly FlowTask[];
  today: string;
  showAssignee: boolean;
  pendingKeys: ReadonlySet<string>;
  onDone: (task: FlowTask) => Promise<void>;
}) {
  const groups = groupCarried(carried);
  if (groups.length === 0) return null;
  return (
    <section className="flow-carried" aria-label="前から残っているもの">
      <h2 className="flow-carried-head">前から残っているもの</h2>
      <p className="flow-carried-lead">
        見張り役を動かし始める前に始まっていたものです。期限を過ぎた数には入れていません。
      </p>
      {groups.map((group) => (
        <details key={group.key} className="flow-group flow-carried-group">
          <summary className="flow-group-head">
            <span className="flow-stage">{group.label}</span>
            {showAssignee && <span>{group.assignee}</span>}
            <span className="flow-count">前から残っているもの {group.count} 件</span>
          </summary>
          <div className="flow-scroll">
            <table className="flow-table flow-task-table">
              <thead>
                <tr>
                  <th scope="col">やること</th>
                  <th scope="col">取引名</th>
                  {showAssignee && <th scope="col">担当</th>}
                  <th scope="col">前の工程</th>
                  <th scope="col">期限</th>
                  <th scope="col">過ぎた日数</th>
                  <th scope="col">開く</th>
                  <th scope="col">済み</th>
                </tr>
              </thead>
              <tbody>
                {group.tasks.map((task) => (
                  <Row
                    key={task.key}
                    task={task}
                    today={today}
                    showAssignee={showAssignee}
                    pending={pendingKeys.has(task.key)}
                    onDone={onDone}
                  />
                ))}
              </tbody>
            </table>
          </div>
        </details>
      ))}
    </section>
  );
}

/** やることが 0 件のときの文。読めていない決まりがあるとき・前から残っているものだけのときは言い切らない */
function zeroMessage(scope: Scope, unreadRules: number, carriedRows: number): string {
  if (unreadRules > 0) {
    return `いま出せるやることは 0 件です。ただし、まだ一度も読めていない決まりが ${String(unreadRules)} 個あるので、ほかにもあるかもしれません。`;
  }
  if (carriedRows > 0) {
    return "新しく始まったやることは 0 件です。動かし始める前から残っているものは、下の「前から残っているもの」にあります。";
  }
  return scope === "unassigned"
    ? "担当が決まっていない行はありません（0 件）。"
    : "いま、やることはありません（0 件）。";
}

function Body({
  data,
  groups,
  carried,
  counts,
  scope,
  isAdmin,
  today,
  doneError,
  refreshError,
  pendingKeys,
  onScope,
  onDone,
}: {
  data: FlowTasksResponse;
  groups: TaskGroup[];
  carried: readonly FlowTask[];
  counts: { overdue: number; today: number; later: number };
  scope: Scope;
  isAdmin: boolean;
  today: string;
  doneError: string;
  refreshError: string;
  pendingKeys: ReadonlySet<string>;
  onScope: (scope: Scope) => void;
  onDone: (task: FlowTask) => Promise<void>;
}) {
  const showAssignee = scope !== "me";
  const openAll =
    groups.reduce((sum, group) => sum + group.tasks.length, 0) <= SMALL_LIST_ROWS;
  const zeroText = zeroMessage(scope, data.unread_rules, carried.length);
  return (
    <>
      {(data.stale || data.problems.length > 0) && (
        <div className="flow-body flow-fresh-wrap">
          <div className="jc-notice flow-fresh">
            <p>
              最後に確かめたのは {formatDateTimeJst(data.as_of, "時刻不明")} です。
              {data.stale && "（少し古い内容です）"}
            </p>
            {data.problems.map((problem) => (
              <p key={problem}>{problem}</p>
            ))}
          </div>
        </div>
      )}
      <p className="jc-snapshot-summary">
        <span>
          期限を過ぎた <strong>{counts.overdue}</strong> 件
        </span>
        <span>
          今日 <strong>{counts.today}</strong> 件
        </span>
        <span>
          あと <strong>{counts.later}</strong> 件
        </span>
      </p>
      <div className="flow-body">
        {refreshError && (
          <p className="jc-notice flow-refresh-error" role="alert">
            {refreshError}
          </p>
        )}
        {isAdmin && (
          <div className="flow-scope" role="group" aria-label="誰のやること">
            {(["me", "all", "unassigned"] as const).map((value) => (
              <button
                key={value}
                type="button"
                className="jc-chip"
                aria-pressed={scope === value}
                onClick={() => {
                  onScope(value);
                }}
              >
                {SCOPE_LABEL[value]}
              </button>
            ))}
          </div>
        )}
        {doneError && (
          <p className="jc-error" role="alert">
            {doneError}
          </p>
        )}
        {groups.length === 0 ? (
          <p className="jc-empty flow-zero">{zeroText}</p>
        ) : (
          groups.map((group) => (
            <Group
              key={group.stage}
              group={group}
              today={today}
              showAssignee={showAssignee}
              openAll={openAll}
              pendingKeys={pendingKeys}
              onDone={onDone}
            />
          ))
        )}
        <Carried
          carried={carried}
          today={today}
          showAssignee={showAssignee}
          pendingKeys={pendingKeys}
          onDone={onDone}
        />
      </div>
    </>
  );
}

function Loading() {
  return (
    <div className="flow-body">
      <p role="status">読み込んでいます…</p>
    </div>
  );
}

function Failure({
  phase,
  onRetry,
}: {
  phase: { kind: "not-running" | "blocked" | "unreadable"; message: string };
  onRetry: () => void;
}) {
  const unreadable = phase.kind === "unreadable";
  return (
    <div className="flow-body">
      <p
        className={unreadable ? "jc-error flow-failure" : "jc-notice flow-failure"}
        role={unreadable ? "alert" : undefined}
      >
        {phase.message}
      </p>
      {unreadable && (
        <button type="button" className="jc-button" onClick={onRetry}>
          読み直す
        </button>
      )}
    </div>
  );
}

/** 画面の本体。AppShell（上の帯とナビ）の中に入れる。 */
export function FlowScreen() {
  const nav = useNav();
  const isAdmin = nav?.is_admin === true;
  // 1-1 より先に作るときは ?mode=fixture（架空の 10 行、テストの見本と同じ）で動かす。
  const fixtureMode = useMemo(
    () => new URLSearchParams(window.location.search).get("mode") === "fixture",
    [],
  );
  // 見本も、対象の人（テスターか管理者）だけに見せる。誰か分かるまでは出さない。
  const fixtureAllowed = nav !== null && (nav.consulting_tester || nav.is_admin);
  const fixtureRefused = fixtureMode && nav !== null && !fixtureAllowed;
  const fixturePending = fixtureMode && nav === null;
  const [scope, setScope] = useState<Scope>("me");
  const [phase, setPhase] = useState<Phase>({ kind: "loading" });
  const [doneKeys, setDoneKeys] = useState<ReadonlySet<string>>(() => new Set());
  const [doneError, setDoneError] = useState("");
  const [refreshError, setRefreshError] = useState("");
  const [pendingKeys, setPendingKeys] = useState<ReadonlySet<string>>(() => new Set());
  const [reloadCount, setReloadCount] = useState(0);
  /** 最後に読めた範囲。読み直しが失敗しても、この範囲の一覧は残す。 */
  const lastReadyScope = useRef<Scope | null>(null);
  /** 「済み」を送っている途中の行（続けて押しても 2 回送らない）。 */
  const inFlight = useRef<Set<string>>(new Set());

  const load = useCallback(
    async (signal: AbortSignal): Promise<void> => {
      if (fixtureMode) {
        setPhase({ kind: "ready", data: buildFixtureResponse(), scope });
        return;
      }
      const owner = scope === "me" ? "me" : "all";
      const result = await apiGet<FlowTasksResponse>(
        `/api/flow/tasks?owner=${owner}`,
        { signal },
      );
      if (signal.aborted) return;
      if (!result.ok) {
        const judged = classify(result.error);
        // 読み直しが 1 回失敗しただけなら、出ていた一覧を残す
        // （403 は権限が変わったかもしれないので、入れ替える）。
        if (judged.kind !== "blocked" && lastReadyScope.current === scope) {
          setRefreshError(REFRESH_FAILED);
          return;
        }
        lastReadyScope.current = null;
        setPhase({ kind: judged.kind, message: judged.message });
        return;
      }
      setRefreshError("");
      if (!result.data.enabled) {
        lastReadyScope.current = null;
        setPhase({ kind: "not-running", message: NOT_RUNNING_DISABLED });
        return;
      }
      if (result.data.as_of.trim() === "") {
        // 1 周目がまだ終わっていない。0 件とも、古い内容とも見せない。
        lastReadyScope.current = null;
        setPhase({ kind: "not-checked" });
        return;
      }
      lastReadyScope.current = scope;
      setPhase({ kind: "ready", data: result.data, scope });
    },
    [fixtureMode, scope],
  );

  // 開いている間は 2 分おきに読み直す。タブが隠れている間は読まない（見えたとき、間隔が過ぎていれば読む）。
  useEffect(() => {
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    let lastLoadedAt = 0;
    const tick = async (): Promise<void> => {
      if (controller.signal.aborted) return;
      if (document.visibilityState === "visible") {
        lastLoadedAt = Date.now();
        await load(controller.signal);
      }
      timer = setTimeout(() => {
        void tick();
      }, REFRESH_MS);
    };
    const onVisibility = (): void => {
      if (document.visibilityState !== "visible") return;
      if (Date.now() - lastLoadedAt < REFRESH_MS) return;
      if (timer !== undefined) clearTimeout(timer);
      void tick();
    };
    void tick();
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      controller.abort();
      if (timer !== undefined) clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [load, reloadCount]);

  const markDone = useCallback(
    async (task: FlowTask): Promise<void> => {
      // 押している間は 1 回だけ送る（2 回目が失敗して「済みにできませんでした」と出ないように）。
      if (inFlight.current.has(task.key)) return;
      inFlight.current.add(task.key);
      setPendingKeys(new Set(inFlight.current));
      setDoneError("");
      try {
        if (!fixtureMode) {
          const result = await apiPost<unknown>(
            `/api/flow/tasks/${encodeURIComponent(task.key)}/done`,
            {},
            { expect: "text" },
          );
          if (!result.ok) {
            setDoneError(doneErrorText(result.error));
            return;
          }
        }
        setDoneKeys((previous) => new Set(previous).add(task.key));
      } finally {
        inFlight.current.delete(task.key);
        setPendingKeys(new Set(inFlight.current));
      }
    },
    [fixtureMode],
  );

  const retry = useCallback(() => {
    setReloadCount((count) => count + 1);
  }, []);

  // 切り替え中の間は、前の範囲の行を見せない（範囲をまたいだ行が混ざらないように）。
  const data = phase.kind === "ready" && phase.scope === scope ? phase.data : null;
  const failure =
    phase.kind === "not-running" ||
    phase.kind === "blocked" ||
    phase.kind === "unreadable"
      ? phase
      : null;
  const today = todayJst();
  const tasks = useMemo(() => {
    if (!data) return [];
    const rest = data.tasks.filter((task) => !doneKeys.has(task.key));
    return scope === "unassigned" ? unassignedOnly(rest) : rest;
  }, [data, doneKeys, scope]);
  const groups = useMemo(() => groupTasks(tasks, today), [tasks, today]);
  const carried = useMemo(() => {
    if (!data) return [];
    const rest = data.carried.filter((task) => !doneKeys.has(task.key));
    return scope === "unassigned" ? unassignedOnly(rest) : rest;
  }, [data, doneKeys, scope]);
  const counts = useMemo(() => summarize(tasks, today), [tasks, today]);

  return (
    <div className="jc-app flow-app">
      <div className="jc-page-heading flow-heading">
        <h1>やること</h1>
        <p className="flow-lead">
          工程の順・期限の順で並べます。開いただけでは、HubSpot にも人にも何も送りません。
        </p>
        <a href="/app/flow?records=">案件の記録を開く</a>
        <button type="button" className="jc-button" onClick={retry}>
          読み直す
        </button>
      </div>
      {fixtureMode && fixtureAllowed && (
        <div className="flow-body flow-fixture-wrap">
          <p className="jc-notice flow-fixture">
            見本です。架空の 10 行で表示しています。本物のデータは表示しません。
          </p>
        </div>
      )}
      {fixtureRefused ? (
        <Failure phase={{ kind: "blocked", message: TESTER_ONLY }} onRetry={retry} />
      ) : fixturePending ? (
        <Loading />
      ) : data ? (
        <Body
          data={data}
          groups={groups}
          carried={carried}
          counts={counts}
          scope={scope}
          isAdmin={isAdmin}
          today={today}
          doneError={doneError}
          refreshError={refreshError}
          pendingKeys={pendingKeys}
          onScope={setScope}
          onDone={markDone}
        />
      ) : phase.kind === "not-checked" ? (
        <div className="flow-body">
          <p className="jc-notice flow-failure">{NOT_CHECKED}</p>
        </div>
      ) : failure ? (
        <Failure phase={failure} onRetry={retry} />
      ) : (
        <Loading />
      )}
      {/* 土台の止まりの見張り（2-14）。管理者だけ。読めなければ何も出さない（やることの画面は止めない） */}
      {!fixtureMode && <Watch isAdmin={isAdmin} />}
    </div>
  );
}

/** /app/flow の入口（案件管理と同じ、上の帯とナビの中に入れる）。 */
export function FlowApp() {
  // ?records= があれば、一覧のかわりに案件の記録を出す（番号が無い・違うときは開く欄だけ）
  const records = new URLSearchParams(window.location.search).get("records");
  return (
    <div className="jc-shell flow-shell">
      <AppShell screen="flow">
        {records === null ? (
          <FlowScreen />
        ) : (
          <Suspense fallback={<p role="status">読み込み中…</p>}>
            <DealRecords dealId={parseDealId(records)} />
          </Suspense>
        )}
      </AppShell>
    </div>
  );
}
