// /app/flow: やること。期限切れと今日の分を一番上に、そのあとは工程の順・期限の順で並べて、
// HubSpot や案件管理・CRM の該当ページへ飛ぶ。注意書きは 1 行にたたんで一覧の下に置く。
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
import {
  createContext,
  lazy,
  Suspense,
  useCallback,
  useContext,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { apiGet, apiPost, ApiHttpError, AuthRequiredError, type ApiError } from "../../api/client";
import { AppShell } from "../../shell";
import { NavAdminContext, useNavAdmin } from "../../shell/consultingTester";
import { useNav } from "../../shell/useNav";
import { formatDateJst, formatDateTimeJst } from "../job-copy/format";
import { OutLink } from "../job-copy/Pressable";
import { withBack } from "../../shared/backToFlow";
import { dealRecordsUrl, parseDealId } from "./dealRecordsUrl";
import { buildFixtureResponse } from "./fixture";
import { rememberView, startView, type Focus, type Scope } from "./flowView";
import { DoneList } from "./DoneList";
import { Members } from "./Members";
import { Watch } from "./Watch";
import {
  arrangeTasks,
  assigneeState,
  bucketOf,
  foldTasks,
  groupCarried,
  hasMembers,
  isOverdue,
  peopleOf,
  summarize,
  listNote,
  splitEnding,
  ENDING_DAYS,
  taskLinks,
  todayJst,
  unassignedOnly,
  unconfirmedKinds,
  type CarriedGroup,
  type Person,
  type TaskFold,
  type TaskGroup,
  formatCount,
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
 * これより多いときは、一番上のまとまり（期限切れと今日の分。無ければ最初の工程）だけ開く。
 */
const SMALL_LIST_ROWS = 20;

const NOT_RUNNING_NO_API =
  "まだ動いていません。やることを作る処理がまだ入っていないため、何も表示できません。";
const NOT_RUNNING_DISABLED =
  "まだ動いていません。設定で止まっているため、やることは作っていません。";
const NOT_CHECKED = "まだ 1 回も確かめていません。";
const TESTER_ONLY = "この画面は、いまは決まった人だけが使えます。";
const FORBIDDEN = "この画面を見る権限がありません。";
const LOGIN_EXPIRED = "ログインが切れています。開き直してログインしてください。";
const UNREADABLE = "読み込めませんでした。少し待ってから「読み直す」を押してください。";
const REFRESH_FAILED = "読み直せませんでした。いま出ているのは、最後に読めた内容です。";
const DONE_FAILED = "済みにできませんでした。少し待ってからもう一度押してください。";

/** 「人で絞る」の「全員」。担当が無い行（空のメール）と分ける。 */
const ALL_PEOPLE = "*";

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

/** はじめに見せる 1 行（?task= か、戻ってきたときの行）。 */
const FocusContext = createContext<Focus | null>(null);

function Row({
  task,
  today,
  showAssignee,
  pending,
  inFold = false,
  carried = false,
  onDone,
}: {
  task: FlowTask;
  today: string;
  showAssignee: boolean;
  pending: boolean;
  /** たたんだ行を開いた中の 1 件か（字下げして出す） */
  inFold?: boolean;
  /** 動かし始める前から残っている行か（期限を過ぎた数に入れないので、期限の印を出さない） */
  carried?: boolean;
  onDone: (task: FlowTask) => Promise<void>;
}) {
  const focus = useContext(FocusContext);
  const isAdmin = useNavAdmin();
  const focused = focus?.key === task.key;
  // 朝の知らせから開いた行は、中（下書き・取引の並び）も開いておく
  const [open, setOpen] = useState(focused && focus.open);
  const [listOpen, setListOpen] = useState(focused && focus.open);
  const rowRef = useRef<HTMLTableRowElement>(null);
  useEffect(() => {
    if (focused) rowRef.current?.scrollIntoView({ block: "center" });
  }, [focused]);
  const draftId = useId();
  const listId = useId();
  const hasDraft = task.has_draft;
  const members = hasMembers(task);
  const inside = task.key.endsWith(":batch")
    ? "内訳"
    : task.object_type === "applicant"
      ? "応募"
      : "取引";
  const links = taskLinks(task, isAdmin);
  const note = listNote(task);
  const bucket = carried ? "later" : bucketOf(task, today);
  const assignee = assigneeState(task);
  const bucketClass =
    bucket === "overdue"
      ? "flow-row flow-row-overdue"
      : bucket === "today"
        ? "flow-row flow-row-today"
        : "flow-row";
  const rowClass = [bucketClass, inFold && "flow-row-in-fold", focused && "flow-row-focused"]
    .filter(Boolean)
    .join(" ");
  const main = (
    <tr ref={rowRef} className={rowClass}>
      <th scope="row">
        <span className="flow-action">{task.action}</span>
        <small className="flow-rule">{task.junction_label}</small>
        {task.count !== null && <small className="flow-rule">対象 {formatCount(task.count)} 件</small>}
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
        {members && (
          <button
            type="button"
            className="jc-button flow-draft-toggle"
            aria-expanded={listOpen}
            aria-controls={listOpen ? listId : undefined}
            aria-label={`${task.title} の${inside}を${listOpen ? "閉じる" : "並べる"}`}
            onClick={() => {
              setListOpen((value) => !value);
            }}
          >
            {listOpen ? `▾ ${inside}を閉じる` : `▸ ${inside}を並べる`}
          </button>
        )}
      </th>
      <td>
        {task.title}
        {task.meeting_on !== undefined && (
          <small className="flow-rule">
            商談 <time dateTime={task.meeting_on}>{formatDateJst(task.meeting_on, "—")}</time>
          </small>
        )}
        {task.ends_on !== undefined && (
          <small className="flow-rule">
            契約の満了 <time dateTime={task.ends_on}>{formatDateJst(task.ends_on, "—")}</time>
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
        {bucket === "today" && <span className="flow-mark flow-mark-today">◆ 今日</span>}
      </td>
      <td
        className={bucket === "overdue" ? "flow-num" : "flow-num flow-cell-none"}
        data-label="過ぎた日数"
      >
        {task.overdue_days > 0
          ? `${String(task.overdue_days)} 営業日`
          : !carried && isOverdue(task, today)
            ? "休みのみ"
            : "—"}
      </td>
      <td>
        <div className="flow-links">
          {/* 件数だけの行の HubSpot の行き先は取引の全件一覧なので出さない（中の取引は「取引を並べる」で開ける） */}
          {task.hubspot_url && !members && (
            <OutLink
              href={task.hubspot_url}
              label="HubSpot で開く"
              name={`${task.title} を HubSpot で開く`}
            />
          )}
          {links.map((link) => (
            <a
              key={link.label}
              href={link.href}
              aria-label={`${task.title} を${link.label}`}
              onClick={() => {
                rememberView({ task: task.key });
              }}
            >
              {link.label}
            </a>
          ))}
          {note !== null && <small className="flow-list-note">{note}</small>}
          {/* 担当が退職・空のため代わりに受けた行は、記録を開けない（担当と管理者だけ。D194） */}
          {task.object_type === "deal" &&
            task.assignee_source !== "instead" &&
            parseDealId(task.object_id) !== null && (
            <a
              href={dealRecordsUrl(task.object_id)}
              aria-label={`${task.title} の記録を開く`}
              onClick={() => {
                rememberView({ task: task.key });
              }}
            >
              記録を開く
            </a>
          )}
          {(!task.hubspot_url || members) && links.length === 0 && (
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
  const below = (id: string, content: ReactNode) => (
    <tr id={id} className="flow-draft-row">
      <td colSpan={showAssignee ? 8 : 7}>
        <div className="flow-draft-slot">{content}</div>
      </td>
    </tr>
  );
  return (
    <>
      {main}
      {members &&
        listOpen &&
        below(
          listId,
          <div className="flow-members-panel">
            <Members taskKey={task.key} rowKey={task.key} applicant={task.object_type === "applicant"} />
          </div>,
        )}
      {hasDraft &&
        open &&
        below(
          draftId,
          <Suspense fallback={<p role="status">読み込み中…</p>}>
            <DraftPanel task={task} />
          </Suspense>,
        )}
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
  const count = `${formatCount(fold.tasks.length)} 件`;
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
          <span className="flow-mark flow-mark-missing">担当が決まっていない {formatCount(missing)} 件</span>
        )}
        {candidates > 0 && (
          <span className="flow-mark flow-mark-candidate">担当は候補 {formatCount(candidates)} 件</span>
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
          <span className="flow-mark flow-mark-overdue">▲ 期限を過ぎた {formatCount(fold.overdue)} 件</span>
        )}
        {fold.today > 0 && (
          <span className="flow-mark flow-mark-today">◆ 今日 {formatCount(fold.today)} 件</span>
        )}
      </td>
      <td className={longest > 0 ? "flow-num" : "flow-num flow-cell-none"} data-label="過ぎた日数">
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

function TaskHead({ showAssignee }: { showAssignee: boolean }) {
  return (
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
  );
}

function Group({
  group,
  today,
  showAssignee,
  startOpen,
  pendingKeys,
  onDone,
}: {
  group: TaskGroup;
  today: string;
  showAssignee: boolean;
  startOpen: boolean;
  pendingKeys: ReadonlySet<string>;
  onDone: (task: FlowTask) => Promise<void>;
}) {
  // 人が開け閉めした後は、その操作を優先する。
  const [toggled, setToggled] = useState<boolean | null>(null);
  const focus = useContext(FocusContext);
  const open = toggled ?? (startOpen || group.tasks.some((task) => task.key === focus?.key));
  // たたんだ行のうち、人が開いたもの（はじめに見せる行が中にあれば、開いておく）
  const [openFolds, setOpenFolds] = useState<ReadonlySet<string>>(
    () =>
      new Set(
        foldTasks(group.tasks, today).flatMap((line) =>
          line.kind === "fold" && line.fold.tasks.some((task) => task.key === focus?.key)
            ? [line.fold.key]
            : [],
        ),
      ),
  );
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
        <span className="flow-count">{formatCount(group.tasks.length)} 件</span>
        {group.overdue > 0 && (
          <span className="flow-mark flow-mark-overdue">▲ 期限を過ぎた {formatCount(group.overdue)} 件</span>
        )}
        {group.today > 0 && (
          <span className="flow-mark flow-mark-today">◆ 今日 {formatCount(group.today)} 件</span>
        )}
      </summary>
      <div className="flow-scroll">
        <table className="flow-table flow-task-table">
          <TaskHead showAssignee={showAssignee} />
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

/** 前から残っているものの 1 まとまり。中の行は、開いたときだけ作る（全員分だと千行を超えるため） */
function CarriedDetails({
  group,
  today,
  showAssignee,
  pendingKeys,
  onDone,
}: {
  group: CarriedGroup;
  today: string;
  showAssignee: boolean;
  pendingKeys: ReadonlySet<string>;
  onDone: (task: FlowTask) => Promise<void>;
}) {
  const focus = useContext(FocusContext);
  const [open, setOpen] = useState(() => group.tasks.some((task) => task.key === focus?.key));
  return (
    <details
      className="flow-group flow-carried-group"
      open={open}
      onToggle={(event) => {
        setOpen(event.currentTarget.open);
      }}
    >
      <summary className="flow-group-head">
        <span className="flow-stage">{group.label}</span>
        {showAssignee && <span>{group.assignee}</span>}
        <span className="flow-count">前から残っているもの {formatCount(group.count)} 件</span>
      </summary>
      {open && (
        <div className="flow-scroll">
          <table className="flow-table flow-task-table">
            <TaskHead showAssignee={showAssignee} />
            <tbody>
              {group.tasks.map((task) => (
                <Row
                  key={task.key}
                  task={task}
                  today={today}
                  showAssignee={showAssignee}
                  pending={pendingKeys.has(task.key)}
                  carried
                  onDone={onDone}
                />
              ))}
            </tbody>
          </table>
        </div>
      )}
    </details>
  );
}

/** 動かし始める前から残っているもの（自分の分は決まりごと・担当ごと、全員分は決まりごとに 1 行） */
function Carried({
  carried,
  byPerson,
  ...rest
}: {
  carried: readonly FlowTask[];
  byPerson: boolean;
  today: string;
  showAssignee: boolean;
  pendingKeys: ReadonlySet<string>;
  onDone: (task: FlowTask) => Promise<void>;
}) {
  const { ending, rest: others } = splitEnding(carried, rest.today);
  const groups = groupCarried(others, byPerson);
  if (carried.length === 0) return null;
  const soon: CarriedGroup = {
    key: "ending",
    junction: "",
    label: `契約の満了まで ${String(ENDING_DAYS)} 日以内`,
    assignee: `${formatCount(peopleOf(ending).length)} 人`,
    count: ending.length,
    tasks: ending,
  };
  return (
    <section className="flow-carried" aria-label="前から残っているもの">
      <h2 className="flow-carried-head">前から残っているもの</h2>
      <p className="flow-carried-lead">
        見張り役を動かし始める前に始まっていたものです。期限を過ぎた数には入れていません。
      </p>
      {ending.length > 0 && <CarriedDetails group={soon} {...rest} />}
      {groups.map((group) => (
        <CarriedDetails key={group.key} group={group} {...rest} />
      ))}
    </section>
  );
}

/** 入っていない案件と、決まりの違い（D156・D157）。いつも出す。 */
export const SCOPE_NOTES = [
  "請負の案件は入っていません（契約の後の行は、リクロジ_納品管理の案件だけです）。",
  "担当者ブロックの会社は、新規の架電一覧では次回日が来ればかけます。前の客へのかけ直し（失注から戻す・解約から戻す・再契約の先）では外しています。",
];

/** 注意書きの場所（件数の行から飛ぶ先）。 */
const NOTES_ID = "flow-notes";

/** 注意書き。1 行にたたみ、開けば全部読める。やることが 0 件のときは、はじめから開いておく。 */
function Notes({ data, startOpen }: { data: FlowTasksResponse; startOpen: boolean }) {
  if (!data.stale && data.problems.length === 0) return null;
  return (
    <details id={NOTES_ID} className="flow-notes" open={startOpen}>
      <summary>
        {data.problems.length > 0 && `読めなかったもの・注意 ${formatCount(data.problems.length)} 件`}
        <span className="flow-count">
          最後に確かめたのは {formatDateTimeJst(data.as_of, "時刻不明")}
        </span>
      </summary>
      {data.problems.length > 0 && (
        <ul>
          {data.problems.map((problem) => (
            <li key={problem}>{problem}</li>
          ))}
        </ul>
      )}
    </details>
  );
}

/**
 * やることが 0 件のときの文。確かめられていないものがあるとき・前から残っているものだけのときは言い切らない。
 * 内容が古いとき（見張り役が止まっているなど）は「いま」と言わず、いつの時点かを書く。
 */
function zeroMessage(
  scope: Scope,
  data: Pick<FlowTasksResponse, "as_of" | "problems" | "stale" | "unread_rules">,
  carriedRows: number,
): string {
  const asOf = data.stale
    ? `${formatDateTimeJst(data.as_of, "前に確かめた時")} の時点では、`
    : null;
  const unconfirmed = unconfirmedKinds(data);
  if (unconfirmed > 0) {
    return `まだ確かめられていないものがあります（${String(unconfirmed)} 種類）。${asOf ?? "いま"}出せるやることは 0 件ですが、ほかにもあるかもしれません。${
      data.problems.length > 0 ? "下の「読めなかったもの・注意」を見てください。" : ""
    }`;
  }
  const later = asOf === null ? "" : "そのあとに増えた分は、まだ確かめていません。";
  if (carriedRows > 0) {
    return `${asOf ?? ""}新しく始まったやることは 0 件です。${later}動かし始める前から残っているものは、下の「前から残っているもの」にあります。`;
  }
  return scope === "unassigned"
    ? `${asOf ?? ""}担当が決まっていない行はありません（0 件）。${later}`
    : `${asOf ?? "いま、"}やることはありません（0 件）。${later}`;
}

function Body({
  data,
  groups,
  carried,
  counts,
  scope,
  isAdmin,
  today,
  people,
  person,
  doneError,
  refreshError,
  pendingKeys,
  onScope,
  onPerson,
  onDone,
  doneList,
}: {
  data: FlowTasksResponse;
  groups: TaskGroup[];
  carried: readonly FlowTask[];
  counts: { overdue: number; today: number; later: number };
  scope: Scope;
  isAdmin: boolean;
  today: string;
  /** 「全員」で絞れる人 */
  people: readonly Person[];
  /** 絞っている人のメール。null なら絞らない */
  person: string | null;
  doneError: string;
  refreshError: string;
  pendingKeys: ReadonlySet<string>;
  onScope: (scope: Scope) => void;
  onPerson: (email: string | null) => void;
  onDone: (task: FlowTask) => Promise<void>;
  /** 自分が済みにした分（戻すための一覧） */
  doneList: ReactNode;
}) {
  const showAssignee = scope !== "me";
  const openAll = groups.reduce((sum, group) => sum + group.tasks.length, 0) <= SMALL_LIST_ROWS;
  const zeroText = zeroMessage(scope, data, carried.length);
  return (
    <>
      <p className="jc-snapshot-summary">
        <span>
          期限を過ぎた <strong>{formatCount(counts.overdue)}</strong> 件
        </span>
        <span>
          今日 <strong>{formatCount(counts.today)}</strong> 件
        </span>
        <span>
          あと <strong>{formatCount(counts.later)}</strong> 件
        </span>
        {data.stale && <span>少し古い内容です</span>}
        {data.problems.length > 0 && (
          <a href={`#${NOTES_ID}`}>読めなかったもの・注意 {formatCount(data.problems.length)} 件（下）</a>
        )}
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
            {scope === "all" && (
              <label className="flow-person">
                人で絞る
                <select
                  value={person ?? ALL_PEOPLE}
                  onChange={(event) => {
                    const { value } = event.currentTarget;
                    onPerson(value === ALL_PEOPLE ? null : value);
                  }}
                >
                  <option value={ALL_PEOPLE}>全員</option>
                  {people.map((p) => (
                    <option key={p.email} value={p.email}>
                      {p.name}（{formatCount(p.rows)} 行）
                    </option>
                  ))}
                </select>
              </label>
            )}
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
          groups.map((group, index) => (
            <Group
              key={group.stage}
              group={group}
              today={today}
              showAssignee={showAssignee}
              startOpen={openAll || index === 0}
              pendingKeys={pendingKeys}
              onDone={onDone}
            />
          ))
        )}
        <Carried
          carried={carried}
          byPerson={scope !== "all"}
          today={today}
          showAssignee={showAssignee}
          pendingKeys={pendingKeys}
          onDone={onDone}
        />
        {doneList}
        <Notes data={data} startOpen={groups.length === 0} />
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
  const [start] = useState(() => startView(window.location.search));
  const [scope, setScope] = useState<Scope>(start.scope);
  const [person, setPerson] = useState<string | null>(start.person);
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
      const result = await apiGet<FlowTasksResponse>(`/api/flow/tasks?owner=${owner}`, { signal });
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

  /** 「済み」を戻したら、その行を隠すのをやめて読み直す。 */
  const onUndone = useCallback((key: string) => {
    setDoneKeys((previous) => new Set([...previous].filter((k) => k !== key)));
    setReloadCount((count) => count + 1);
  }, []);

  const retry = useCallback(() => {
    setReloadCount((count) => count + 1);
  }, []);

  // 切り替え中の間は、前の範囲の行を見せない（範囲をまたいだ行が混ざらないように）。
  const data = phase.kind === "ready" && phase.scope === scope ? phase.data : null;
  const failure =
    phase.kind === "not-running" || phase.kind === "blocked" || phase.kind === "unreadable"
      ? phase
      : null;
  const today = todayJst();
  const inScope = useCallback(
    (rows: readonly FlowTask[]): FlowTask[] => {
      const rest = rows.filter((task) => !doneKeys.has(task.key));
      return scope === "unassigned" ? unassignedOnly(rest) : rest;
    },
    [doneKeys, scope],
  );
  const allTasks = useMemo(() => inScope(data?.tasks ?? []), [data, inScope]);
  const allCarried = useMemo(() => inScope(data?.carried ?? []), [data, inScope]);
  const people = useMemo(
    () => (scope === "all" ? peopleOf([...allTasks, ...allCarried]) : []),
    [scope, allTasks, allCarried],
  );
  // 読み直して行が無くなった人・「全員」以外では絞らない
  const picked = people.some((p) => p.email === person) ? person : null;
  const [tasks, carried] = useMemo(() => {
    const byPerson = (rows: FlowTask[]) =>
      picked === null ? rows : rows.filter((task) => (task.assignee_email ?? "") === picked);
    return [byPerson(allTasks), byPerson(allCarried)];
  }, [allTasks, allCarried, picked]);
  // 行から別の画面へ進んで戻ったときに、同じ絞り込みで出す
  useEffect(() => {
    rememberView({ scope, person });
  }, [scope, person]);
  const { focus } = start;
  const focusMissing =
    focus?.open === true &&
    data !== null &&
    ![...tasks, ...carried].some((task) => task.key === focus.key);
  const groups = useMemo(() => arrangeTasks(tasks, today), [tasks, today]);
  const counts = useMemo(() => summarize(tasks, today), [tasks, today]);

  return (
    <div className="jc-app flow-app">
      <div className="jc-page-heading flow-heading">
        <h1>やること</h1>
        <p className="flow-lead">
          期限切れと今日の分が先、そのあとは工程の順です。開いただけでは何も送りません。
        </p>
        <ul className="flow-scope-notes">
          {SCOPE_NOTES.map((note) => (
            <li key={note}>{note}</li>
          ))}
        </ul>
        <a href="/app/flow?records=">案件の記録を開く</a>
        <a href={withBack("/app/job-copy?view=weekly")}>今週の見直しを開く</a>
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
        <NavAdminContext.Provider value={isAdmin}>
          <FocusContext.Provider value={focus}>
            {focusMissing && (
              <div className="flow-body">
                <p className="jc-notice">
                  開こうとした行は、いまの一覧にありません。終わって消えたか、
                  {isAdmin && scope === "me"
                    ? "ほかの人の行です（「全員」にすると探せます）。"
                    : "条件から外れました。"}
                </p>
              </div>
            )}
            <Body
              data={data}
              groups={groups}
              carried={carried}
              counts={counts}
              scope={scope}
              isAdmin={isAdmin}
              today={today}
              people={people}
              person={picked}
              doneError={doneError}
              refreshError={refreshError}
              pendingKeys={pendingKeys}
              onScope={setScope}
              onPerson={setPerson}
              onDone={markDone}
              doneList={
                fixtureMode ? null : <DoneList version={doneKeys.size} onUndone={onUndone} />
              }
            />
          </FocusContext.Provider>
        </NavAdminContext.Provider>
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
