// やることの見本（架空の 10 行）。1-1（API）より先に画面を作るとき・スクリーンショット・テストで使う。
//
// すべて合成データ。会社・担当・取引・応募の名前も、HubSpot のポータル ID も、本物ではない。
// 応募の行は「応募」と番号だけ（応募者の名前・電話は持たない）。
// 期限は「今日」からの日数で決めるので、いつ開いても期限を過ぎた行・今日・あとが混ざる。
// 型は 1-1（流れの見張り役）の ts-rs の生成物。
import type { AssigneeSource } from "../../generated/AssigneeSource";
import type { FlowTask } from "../../generated/FlowTask";
import type { FlowTasksResponse } from "../../generated/FlowTasksResponse";
import { todayJst } from "./flowModel";

const DAY_MS = 86_400_000;

function shiftDay(today: string, days: number): string {
  const base = Date.parse(`${today}T00:00:00Z`);
  return new Date(base + days * DAY_MS).toISOString().slice(0, 10);
}

function at(day: string, time: string): string {
  return `${day}T${time}:00+09:00`;
}

interface DealRow {
  junction: string;
  junction_label: string;
  step_from: string;
  action: string;
  assignee: { name: string; email: string } | null;
  title: string;
  id: string;
  /** 始まりは何日前か。 */
  startedDaysAgo: number;
  /** 期限は今日から何日後か（負なら過ぎている）。 */
  dueInDays: number;
  /** 期限を過ぎた営業日（過ぎていなければ 0）。 */
  overdueDays: number;
  count?: number;
  canMarkDone?: boolean;
  assigneeMissing?: boolean;
  /** 担当の決まり方。書かない行は "confirmed"。 */
  assigneeSource?: AssigneeSource;
  /** 下書きの有無。書かない行は false。 */
  hasDraft?: boolean;
}

function deal(today: string, row: DealRow): FlowTask {
  const startedAt = at(shiftDay(today, -row.startedDaysAgo), "09:30");
  return {
    // key は「決まりID + 取引ID + 始まりの時刻」（1-1 と同じ作り方）。
    key: `${row.junction}:${row.id}:${startedAt}`,
    junction: row.junction,
    junction_label: row.junction_label,
    step_from: row.step_from,
    action: row.action,
    assignee_email: row.assignee?.email ?? null,
    assignee_name: row.assignee?.name ?? null,
    assignee_missing: row.assigneeMissing ?? false,
    assignee_source: row.assigneeSource ?? "confirmed",
    has_draft: row.hasDraft ?? false,
    object_type: "deal",
    object_id: row.id,
    title: row.title,
    started_at: startedAt,
    due_on: shiftDay(today, row.dueInDays),
    overdue_days: row.overdueDays,
    count: row.count ?? null,
    carried_count: null,
    can_mark_done: row.canMarkDone ?? false,
    // ポータル ID 0 は架空（実在しない）。
    hubspot_url: `https://app.hubspot.com/contacts/0/record/0-3/${row.id}`,
    app_url: `/app/job-copy?deal=${row.id}`,
  };
}

/** 見本の行数。 */
export const FIXTURE_ROWS = 10;

/**
 * 架空の 10 行の応答を作る。`today` を渡すと期限がその日基準で決まる（テストで日付を固定する）。
 * 内訳: 期限を過ぎた 3 件・今日 3 件・あと 4 件。工程は 架電・アポ・受注・初回・応募・引き継ぎ・
 * 継続・再契約・そのほか（1-1 の表に無い番号 J26）に散らばる。
 */
export function buildFixtureResponse(today: string = todayJst()): FlowTasksResponse {
  const a = { name: "合成担当A", email: "synthetic-a@example.test" };
  const b = { name: "合成担当B", email: "synthetic-b@example.test" };
  const c = { name: "合成担当C", email: "synthetic-c@example.test" };
  const d = { name: "合成担当D", email: "synthetic-d@example.test" };
  const e = { name: "合成担当E", email: "synthetic-e@example.test" };
  const fallback = { name: "合成管理者", email: "synthetic-fallback@example.test" };

  const applicantStartedAt = at(shiftDay(today, -1), "16:10");
  const applicant: FlowTask = {
    key: `J21:900006:${applicantStartedAt}`,
    junction: "J21",
    junction_label: "応募の一次対応",
    step_from: "応募が一次対応のステージに入った",
    action: "応募者に一次対応をする",
    assignee_email: c.email,
    assignee_name: c.name,
    assignee_missing: false,
    assignee_source: "confirmed",
    has_draft: false,
    object_type: "applicant",
    object_id: "900006",
    // 応募は「応募」と番号だけ。応募者の名前は出さない。
    title: "応募 900006",
    started_at: applicantStartedAt,
    due_on: shiftDay(today, 0),
    overdue_days: 0,
    count: null,
    carried_count: null,
    can_mark_done: false,
    hubspot_url: "https://app.hubspot.com/contacts/0/record/0-421/900006",
    app_url: "/app/crm?crmMode=applicants&applicant=900006",
  };

  const tasks: FlowTask[] = [
    deal(today, {
      junction: "J04",
      junction_label: "配った後の架電",
      step_from: "担当を付けて配った",
      action: "架電を始める（番号が空の先は調べる）",
      assignee: a,
      title: "合成案件 101（合成会社ア）",
      id: "900001",
      startedDaysAgo: 12,
      dueInDays: -3,
      overdueDays: 3,
      count: 7,
      assigneeSource: "confirmed",
      hasDraft: false,
    }),
    deal(today, {
      junction: "J06",
      junction_label: "BPO のアポを FS に渡す",
      step_from: "BPO がアポを取った",
      action: "FS へ担当を替え、会議と案内を用意する",
      assignee: b,
      title: "合成案件 102（合成会社イ）",
      id: "900002",
      startedDaysAgo: 8,
      dueInDays: -1,
      overdueDays: 1,
      assigneeSource: "deal_field",
      hasDraft: false,
    }),
    deal(today, {
      junction: "J10",
      junction_label: "A ヨミの申込書",
      step_from: "商談の結果、A ヨミに入った",
      action: "申込書を作って送る",
      assignee: e,
      title: "合成案件 103（合成会社ウ）",
      id: "900003",
      startedDaysAgo: 11,
      dueInDays: -2,
      overdueDays: 2,
      assigneeSource: "confirmed",
      hasDraft: false,
    }),
    deal(today, {
      junction: "J07",
      junction_label: "商談の前日の確認",
      step_from: "アポ日確定に入った",
      action: "明日の商談の前確の電話をする",
      assignee: a,
      title: "合成案件 104（合成会社エ）",
      id: "900004",
      startedDaysAgo: 6,
      dueInDays: 0,
      overdueDays: 0,
      assigneeSource: "deal_field",
      hasDraft: false,
    }),
    deal(today, {
      junction: "J19",
      junction_label: "初回 MTG の日程",
      step_from: "契約開始日が来た",
      action: "初回 MTG の日程を決める",
      assignee: d,
      title: "合成案件 105（合成会社オ）",
      id: "900005",
      startedDaysAgo: 4,
      dueInDays: 0,
      overdueDays: 0,
      assigneeSource: "confirmed",
      hasDraft: false,
    }),
    applicant,
    deal(today, {
      junction: "J18",
      junction_label: "FS から CS への引き継ぎ",
      step_from: "CS の担当が決まった",
      action: "引き継ぎの 4 行を渡す",
      assignee: d,
      title: "合成案件 107（合成会社カ）",
      id: "900007",
      startedDaysAgo: 1,
      dueInDays: 1,
      overdueDays: 0,
      canMarkDone: true,
      assigneeSource: "confirmed",
      // 下書きが添えてある例。開く所は後の PR で足す（いまは画面に出さない）。
      hasDraft: true,
    }),
    deal(today, {
      junction: "J23",
      junction_label: "満了 90 日前の継続の情報",
      step_from: "契約満了日の 90 日前になった",
      action: "継続の情報を取引に書く",
      assignee: d,
      title: "合成案件 108（合成会社キ）",
      id: "900008",
      startedDaysAgo: 10,
      dueInDays: 9,
      overdueDays: 0,
      // 担当が候補の例（画面では「担当は候補」と文字で出す）。
      assigneeSource: "candidate",
      hasDraft: false,
    }),
    deal(today, {
      junction: "J25",
      junction_label: "解約の 3 か月後",
      step_from: "解約済に入った",
      action: "前の成果と解約の理由を添えて FS に回す",
      assignee: fallback,
      title: "合成案件 109（合成会社ク）",
      id: "900009",
      startedDaysAgo: 15,
      dueInDays: 30,
      overdueDays: 0,
      canMarkDone: true,
      assigneeMissing: true,
      assigneeSource: "fallback",
      hasDraft: false,
    }),
    deal(today, {
      // 1-1 の決まりの表に無い番号の例（画面では最後の「そのほか」に出る）。
      junction: "J26",
      junction_label: "キャンセルの承認",
      step_from: "キャンセルのステージに入った",
      action: "承認の段を 1 つ進める",
      assignee: b,
      title: "合成案件 110（合成会社ケ）",
      id: "900010",
      startedDaysAgo: 3,
      dueInDays: 5,
      overdueDays: 0,
    }),
  ];

  return {
    as_of: at(today, "09:15"),
    stale: false,
    enabled: true,
    problems: [],
    tasks,
    carried: [],
    unread_rules: 0,
  };
}

/** 「やること 0 件」の見本（読めたが 1 件も無い）。 */
export function buildEmptyResponse(today: string = todayJst()): FlowTasksResponse {
  return { as_of: at(today, "09:15"), stale: false, enabled: true, problems: [], tasks: [], carried: [], unread_rules: 0 };
}
