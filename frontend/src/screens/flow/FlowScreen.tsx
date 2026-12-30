// /app/flow: やること。工程の順・期限の順で並べて、HubSpot や案件管理・CRM の該当ページへ飛ぶ。
// 読むだけ（1-1 の API を読む。HubSpot にも人にも何も送らない）。
//
// - 1-1 がまだ無い・404・enabled=false のときは「まだ動いていません」と出す（エラーの画面にしない）。
// - 「やること 0 件」と「読めなかった」は別々の文面・別々の見た目で出す。
// - 開いている間は 2 分おきに読み直す。タブが隠れている間は読まない。
// - テスターでない人が直接開いたときは、proactive と同じ文面を出す（API が 403 で返す）。
import { useCallback, useEffect, useMemo, useState } from "react";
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
import { buildFixtureResponse } from "./fixture";
import {
  assigneeState,
  bucketOf,
  groupTasks,
  summarize,
  todayJst,
  unassignedOnly,
  type TaskGroup,
} from "./flowModel";
import type { FlowTask, FlowTasksResponse } from "./types";

/** 開いている間の読み直し間隔。 */
const REFRESH_MS = 120_000;

/**
 * 仮: 全体の行数がこの数までなら、畳んだ工程も全部開く（少ないときは畳む意味がないため）。
 * これより多いときは、期限を過ぎた行・今日の行がある工程だけ開く。
 */
const SMALL_LIST_ROWS = 20;

const NOT_RUNNING_NO_API =
  "まだ動いていません。やることを作る処理（API）がまだ入っていないため、何も表示できません。";
const NOT_RUNNING_DISABLED =
  "まだ動いていません。設定で止まっているため、やることは作っていません。";
const TESTER_ONLY = "この画面は、いまは決まった人だけが使えます。";
const FORBIDDEN = "この画面を見る権限がありません。";
const LOGIN_EXPIRED =
  "ログインが切れています。開き直してログインしてください。";
const UNREADABLE =
  "読み込めませんでした。少し待ってから「読み直す」を押してください。";

type Scope = "me" | "all" | "unassigned";

const SCOPE_LABEL: Record<Scope, string> = {
  me: "自分",
  all: "全員",
  unassigned: "担当が決まっていない",
};

type Phase =
  | { kind: "loading" }
  | { kind: "not-running"; message: string }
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
    const body = error.body as { code?: unknown } | null | undefined;
    if (body?.code === "consulting_tester_only") {
      return { kind: "blocked", message: TESTER_ONLY };
    }
    if (error.status === 403) return { kind: "blocked", message: FORBIDDEN };
  }
  return { kind: "unreadable", message: UNREADABLE };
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
  onDone,
}: {
  task: FlowTask;
  today: string;
  showAssignee: boolean;
  onDone: (task: FlowTask) => Promise<void>;
}) {
  const bucket = bucketOf(task, today);
  const assignee = assigneeState(task);
  const rowClass =
    bucket === "overdue"
      ? "flow-row flow-row-overdue"
      : bucket === "today"
        ? "flow-row flow-row-today"
        : "flow-row";
  return (
    <tr className={rowClass}>
      <th scope="row">
        <span className="flow-action">{task.action}</span>
        <small className="flow-rule">
          {task.junction}・{task.junction_label}
        </small>
        {task.count !== null && (
          <small className="flow-rule">対象 {task.count} 件</small>
        )}
      </th>
      <td>
        {task.title}
        {assignee === "fallback" && (
          <span className="flow-mark flow-mark-missing">担当が決まっていない</span>
        )}
        {assignee === "candidate" && (
          <span className="flow-mark flow-mark-candidate">担当は候補</span>
        )}
      </td>
      {showAssignee && <td>{assigneeText(task)}</td>}
      <td>{task.step_from}</td>
      <td className="flow-nowrap">
        <time dateTime={task.due_on}>{formatDateJst(task.due_on, "—")}</time>
        {bucket === "overdue" && (
          <span className="flow-mark flow-mark-overdue">▲ 期限を過ぎた</span>
        )}
        {bucket === "today" && (
          <span className="flow-mark flow-mark-today">◆ 今日</span>
        )}
      </td>
      <td className="flow-num">
        {task.overdue_days > 0 ? `${String(task.overdue_days)} 営業日` : "—"}
      </td>
      <td>
        <div className="flow-links">
          {task.hubspot_url ? (
            <OutLink
              href={task.hubspot_url}
              label="HubSpot で開く"
              name={`${task.title} を HubSpot で開く`}
            />
          ) : (
            <span className="flow-none">—</span>
          )}
          {task.app_url ? (
            <a href={task.app_url}>{appLinkLabel(task.app_url)}</a>
          ) : (
            <span className="flow-none">—</span>
          )}
        </div>
      </td>
      <td>
        {task.can_mark_done ? (
          <button
            type="button"
            className="jc-button"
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
}

function Group({
  group,
  today,
  showAssignee,
  openAll,
  onDone,
}: {
  group: TaskGroup;
  today: string;
  showAssignee: boolean;
  openAll: boolean;
  onDone: (task: FlowTask) => Promise<void>;
}) {
  // 期限を過ぎた行・今日の行がある工程は最初から開く。人が開いた後はその操作を優先する。
  const [toggled, setToggled] = useState<boolean | null>(null);
  const open = toggled ?? (openAll || group.overdue > 0 || group.today > 0);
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
        <table className="flow-table">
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
                onDone={onDone}
              />
            ))}
          </tbody>
        </table>
      </div>
    </details>
  );
}

function Body({
  data,
  groups,
  counts,
  scope,
  isAdmin,
  today,
  doneError,
  onScope,
  onDone,
}: {
  data: FlowTasksResponse;
  groups: TaskGroup[];
  counts: { overdue: number; today: number; later: number };
  scope: Scope;
  isAdmin: boolean;
  today: string;
  doneError: string;
  onScope: (scope: Scope) => void;
  onDone: (task: FlowTask) => Promise<void>;
}) {
  const showAssignee = scope !== "me";
  const openAll = groups.reduce((sum, group) => sum + group.tasks.length, 0) <= SMALL_LIST_ROWS;
  const zeroText =
    scope === "unassigned"
      ? "担当が決まっていない行はありません（0 件）。"
      : "いま、やることはありません（0 件）。";
  return (
    <>
      {(data.stale || data.problems.length > 0) && (
        <div className="flow-body flow-fresh-wrap">
          <div className="jc-notice flow-fresh">
            <p>
              最後に確かめたのは {formatDateTimeJst(data.as_of, "時刻不明")} です。
              {data.stale && "（2 周回より古い内容です）"}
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
              onDone={onDone}
            />
          ))
        )}
      </div>
    </>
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
  const [scope, setScope] = useState<Scope>("me");
  const [phase, setPhase] = useState<Phase>({ kind: "loading" });
  const [doneKeys, setDoneKeys] = useState<ReadonlySet<string>>(() => new Set());
  const [doneError, setDoneError] = useState("");
  const [reloadCount, setReloadCount] = useState(0);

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
        setPhase({ kind: judged.kind, message: judged.message });
        return;
      }
      if (!result.data.enabled) {
        setPhase({ kind: "not-running", message: NOT_RUNNING_DISABLED });
        return;
      }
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
      setDoneError("");
      if (!fixtureMode) {
        const result = await apiPost<unknown>(
          `/api/flow/tasks/${encodeURIComponent(task.key)}/done`,
          {},
          { expect: "text" },
        );
        if (!result.ok) {
          setDoneError(
            "済みにできませんでした。少し待ってからもう一度押してください。",
          );
          return;
        }
      }
      setDoneKeys((previous) => new Set(previous).add(task.key));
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
  const counts = useMemo(() => summarize(tasks, today), [tasks, today]);

  return (
    <div className="jc-app flow-app">
      <div className="jc-page-heading flow-heading">
        <h1>やること</h1>
        <p className="flow-lead">
          工程の順・期限の順で並べます。読むだけです。HubSpot にも人にも何も送りません。
        </p>
        <button type="button" className="jc-button" onClick={retry}>
          読み直す
        </button>
      </div>
      {fixtureMode && (
        <div className="flow-body flow-fixture-wrap">
          <p className="jc-notice flow-fixture">
            見本です。架空の 10 行で表示しています（?mode=fixture）。本物のデータは表示しません。
          </p>
        </div>
      )}
      {data ? (
        <Body
          data={data}
          groups={groups}
          counts={counts}
          scope={scope}
          isAdmin={isAdmin}
          today={today}
          doneError={doneError}
          onScope={setScope}
          onDone={markDone}
        />
      ) : failure ? (
        <Failure phase={failure} onRetry={retry} />
      ) : (
        <div className="flow-body">
          <p role="status">読み込んでいます…</p>
        </div>
      )}
    </div>
  );
}

/** /app/flow の入口（案件管理と同じ、上の帯とナビの中に入れる）。 */
export function FlowApp() {
  return (
    <div className="jc-shell flow-shell">
      <AppShell screen="flow">
        <FlowScreen />
      </AppShell>
    </div>
  );
}
