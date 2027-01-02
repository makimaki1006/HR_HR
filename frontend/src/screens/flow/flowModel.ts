// やることの画面の見せ方（純粋関数）。API の応答を、工程の順・期限の順に並べる。
//
// 工程の順は「つなぎ目の番号」（J01〜J26 と、その枝）から決める。番号ごとにどの工程へ入れるかは
// 1-1 の決まりの表と同じ番号で割り当てた。表に無い番号（J27 など）や、こちらが知らない
// 番号は最後の「そのほか」に出す。行は落とさない。期限切れと今日の分は、工程によらず一番上にまとめる。
import { ApiHttpError, type ApiError } from "../../api/client";
import { withBack } from "../../shared/backToFlow";
import type { FlowTask } from "../../generated/FlowTask";
import type { FlowTasksResponse } from "../../generated/FlowTasksResponse";

export type StageId =
  | "now"
  | "list"
  | "call"
  | "apo"
  | "meeting"
  | "order"
  | "handover"
  | "first"
  | "listing"
  | "applicant"
  | "operation"
  | "renewal"
  | "cancel"
  | "recontract"
  | "other";

/** 工程の順（リスト → 架電 → … → 再契約 → そのほか）。 */
export const STAGES: readonly { id: StageId; label: string }[] = [
  { id: "list", label: "リスト" },
  { id: "call", label: "架電" },
  { id: "apo", label: "アポ" },
  { id: "meeting", label: "商談" },
  { id: "order", label: "受注" },
  { id: "handover", label: "引き継ぎ" },
  { id: "first", label: "初回" },
  { id: "listing", label: "掲載" },
  { id: "applicant", label: "応募" },
  { id: "operation", label: "運用" },
  { id: "renewal", label: "継続" },
  { id: "cancel", label: "キャンセル" },
  { id: "recontract", label: "再契約" },
  { id: "other", label: "そのほか" },
];

const OTHER: StageId = "other";

/**
 * つなぎ目の番号 → 工程。J01〜J26 と、その枝を書いている（1-1 の決まりの表が使う番号）。
 * ここに無い番号は「そのほか」に出す（落とさない）。1-1 の表に番号が足えたら、ここに 1 行足す。
 */
const JUNCTION_STAGE: Readonly<Record<string, StageId>> = {
  J01: "list", // 月初: 目標 → リストの量を決める
  J01c: "list", // 月初: ユニットの目標を個人まで割る
  J01b: "list", // 月の最後の営業日: 来月の目標の案
  J02: "list", // リストを集める → HubSpot に入れる
  J03: "list", // 取り込み → FS と BPO に配る
  J03c: "list", // 配った → 同じ会社が FS と BPO の両方にある
  J04: "call", // 配った → 架電を始める
  J04c: "call", // 再架電日を入れた → 再架電日が来たら架電する
  J04h: "call", // 月初: 止めている先を見直す (BPO)
  J04i: "call", // 月初: 止めている先を見直す (新規営業)
  J04j: "call", // 月初: 不通のままの取引を配り直すか決める (BPO)
  J04e: "call", // アポ前のかけ直すステージ → 次にかける日を入れる
  J04k: "call", // 失注の後に電話した → 次にかける日を入れる（J04e の行に足す）
  J04f: "call", // 再架電日のあとに電話した → 再架電日を直す
  J04g: "call", // 再架電日から 30 日を過ぎた → 戻すか決める
  J04d: "call", // 日程確保・SV依頼・番号検索 → 次回架電日を入れる
  J05: "call", // 架電 → アポ日確定
  J05b: "call", // 毎週: ユニット長の 1on1 の材料
  J05c: "call", // 毎営業日: ユニット長が期限切れの多い人に声をかける
  J11: "call", // 失注 → 期間を空けて架電に戻る
  J11c: "call", // 前の電話から 90 日、次の日付も過ぎた → 架電に戻す（J11 の行に足す）
  J11b: "call", // 失注から半年を過ぎた → 件数を事業部長が見る
  J06: "apo", // BPO のアポ → FS に渡す
  J06b: "apo", // FS に渡った BPO のアポ → 会議と案内を用意する
  J06c: "apo", // 新規営業が自分で取ったアポ → 会議と案内を送る
  J06d: "apo", // BPO の案件差戻 → 件数を SV が見る
  J07b: "apo", // 商談予定日が空のアポ → 商談日を入れる
  J07c: "apo", // リクロジエージェントのアポに今回の商談日が無い → 日を入れる
  J07: "apo", // アポ日確定 → 商談の前日の確認
  J07d: "apo", // アポ日確定 → ユニット長が同席するか決める
  J08: "meeting", // 商談の翌営業日、まだアポ日確定のまま
  J08b: "meeting", // 商談の日にメモが付いた → フォローを送る
  J08f: "meeting", // リクロジエージェントの旧ステージに残っている
  J08c: "meeting", // ヨミの商談が止まっている（予定が過ぎた次の日から）
  J08e: "meeting", // リクロジエージェントの商談が止まっている（予定が過ぎた次の日から）
  J08d: "meeting", // 商談のキャンセル → 日を取り直す（予定が過ぎた次の日から）
  J09: "meeting", // 商談日が来た → BPO の取引を実施処理・未実施処理へ
  J09b: "meeting", // 商談が実施できなかった → 取り直すか、次回架電日を入れる
  J09c: "meeting", // 済んだ商談が商談実施処理のまま → 結果を入れる
  J10: "order", // 商談 → A ヨミ（申込書を送る）
  J10c: "order", // 申込書を送って 2 日 → 返事を確かめる
  J12: "order", // A ヨミ → 申込書を作って送る
  J13: "order", // 申込書が返る → 成約
  J13c: "order", // 申込書を確かめた → 成約へ移す
  J14: "order", // 成約 → 計上の取引・納品管理へ
  J14b: "order", // 成約から 1 営業日 → 計上の取引が無い
  J14c: "order", // リクロジエージェントの契約の後が止まっている（予定が過ぎた次の日から）
  J15: "order", // 計上: 1 次チェック待ち
  J15c: "order", // 計上: 計上待ち
  J15d: "order", // 計上: 差し戻された → 商談の担当が直す
  J15e: "order", // 計上: 差し戻したままの件数
  J15b: "order", // 計上: キャンセルになった（計上と承認の記録）
  J16: "order", // 計上済 → 請求・入金
  J16b: "order", // 月末 → 会計ソフトのファイル
  J16c: "order", // 月初 → 請求書の下書き
  J16d: "order", // 毎週 → 入金の確かめと未入金
  J16e: "order", // 請求の期日 → 入金が無い
  J16f: "order", // 着金待ちのまま期日を過ぎた → 着金したかの確かめ
  J17: "handover", // 成約 → CS の担当を決める
  J17b: "handover", // 担当が決まった → 初回の案内を送る
  J18: "handover", // 担当が決まった → FS から CS へ引き継ぐ
  J19: "first", // 契約開始日 → 初回 MTG
  J19b: "first", // 初回 MTG の予定日 → 初回 MTG
  J19d: "first", // 担当が決まった → 準備
  J19e: "first", // 契約開始日に予定日が空 → 営業の担当が日を決める
  J19g: "first", // 同じ取引を責任者にも
  J19f: "first", // 契約開始から 3 営業日目を過ぎた → マネージャーが確かめる
  J19h: "first", // 同じ取引を担当にも
  J20b: "listing", // 初回 MTG → 掲載前の確認
  J20: "listing", // 初回 MTG → 議事・宿題 → 求人の初稿 → 掲載
  J20c: "operation", // MTG で約束したこと（初回・定期のどちらの MTG も）
  J20d: "operation", // MTG の当日（初回・定期）→ まとめと宿題を送る
  J20e: "listing", // 求人が掲載中になった → 顧客に知らせる
  J20f: "operation", // 顧客の宿題の期限が過ぎた → 催促する
  J21: "applicant", // 掲載 → 応募 → 一次対応
  J21b: "applicant", // 応募 → 顧客への報告
  J22: "operation", // 運用 → 定期 MTG
  J22b: "operation", // 掲載中の求人が 0 件
  J22c: "operation", // 毎週金曜 → 7 日応募が無い
  J22d: "operation", // 定期 MTG の予定日の 2 営業日前
  J23: "renewal", // 満了 90 日前 → 継続の情報
  J24: "renewal", // 満了 60 日前 → 継続 MTG
  J24b: "renewal", // 満了の 10 営業日前 → 続けるか終わるかを決める
  J24c: "renewal", // 継続済 → 次の契約の取引を作る
  J24d: "renewal", // 継続済で次の契約が無いまま 91 日 → 件数を業務管理部が見る
  J26: "cancel", // キャンセルの相談が入った → CS マネージャーが承認するか決める
  J26b: "cancel", // 返金のある相談 → 事業部長が承認するか決める
  J26c: "cancel", // 承認された → 解除合意書を送る
  J26d: "cancel", // 合意書を送って 5 営業日 → 返事を確かめる
  J26e: "cancel", // 合意書が返った → 計上にキャンセルの取引を作る
  J26f: "cancel", // キャンセルを計上した → 返金する
  J26g: "cancel", // キャンセルを計上した → 納品管理を閉じる
  J25: "recontract", // 解約 → 3 か月 → 再契約の先の一覧を見て、かける人を決める
};

/** つなぎ目の番号が入る工程。知らない番号・空文字は「そのほか」。 */
export function stageOf(junction: string): StageId {
  return JUNCTION_STAGE[junction] ?? OTHER;
}

const JUNCTION_NUMBER = /^J(\d+)([a-z]?)$/;

/**
 * 同じ工程の中の並び用。J15 → J15b → J16 の順に並ぶよう、番号の 10 倍に枝の文字を足す
 * （J15 = 150、J15b = 152、J16 = 160）。読めない番号は最後。
 */
export function junctionRank(junction: string): number {
  const matched = JUNCTION_NUMBER.exec(junction);
  if (!matched) return Number.MAX_SAFE_INTEGER;
  const number = Number(matched[1]);
  const branch = matched[2] ?? "";
  const branchRank = branch === "" ? 0 : branch.charCodeAt(0) - 96;
  return number * 10 + branchRank;
}

const DATE = /^\d{4}-\d{2}-\d{2}$/;
const JST_OFFSET_MS = 9 * 60 * 60 * 1000;

/** 日本時間の今日（YYYY-MM-DD）。 */
export function todayJst(now: Date = new Date()): string {
  return new Date(now.getTime() + JST_OFFSET_MS).toISOString().slice(0, 10);
}

/**
 * 期限を過ぎているか。サーバの `overdue_days`（営業日）が 1 以上なら過ぎている。
 * 営業日で 0 日でも、期限の日が今日より前なら「過ぎている」とする（表示の区切りを 1 つに保つため）。
 */
export function isOverdue(task: FlowTask, today: string): boolean {
  if (task.overdue_days > 0) return true;
  return DATE.test(task.due_on) && task.due_on < today;
}

export type Bucket = "overdue" | "today" | "later";

/** 上の 3 つの区切り。3 つで全件を分ける（どれにも入らない行を作らない）。 */
export function bucketOf(task: FlowTask, today: string): Bucket {
  if (isOverdue(task, today)) return "overdue";
  return task.due_on === today ? "today" : "later";
}

export interface Summary {
  overdue: number;
  today: number;
  later: number;
}

/** 「期限を過ぎた N 件・今日 N 件・あと N 件」。 */
export function summarize(tasks: readonly FlowTask[], today: string): Summary {
  const summary: Summary = { overdue: 0, today: 0, later: 0 };
  for (const task of tasks) summary[bucketOf(task, today)] += 1;
  return summary;
}

/** 商談の近い順。商談の日が無い行は後ろ。 */
function compareMeeting(a: FlowTask, b: FlowTask): number {
  const left = a.meeting_on ?? "9999";
  const right = b.meeting_on ?? "9999";
  return left === right ? 0 : left < right ? -1 : 1;
}

/** 応募は新しい順（今日・昨日の応募を先に。D245）。応募でない行は並べ替えない。 */
function compareNewApplicant(a: FlowTask, b: FlowTask): number {
  if (a.object_type !== "applicant" || b.object_type !== "applicant") return 0;
  return a.started_at === b.started_at ? 0 : a.started_at > b.started_at ? -1 : 1;
}

/**
 * 行の並び。期限を過ぎた行を先頭に、その後は期限の日の順、同じ日はつなぎ目の番号順、
 * 同じ番号は商談の近い順。
 */
export function compareTasks(a: FlowTask, b: FlowTask, today: string): number {
  const overdue = Number(isOverdue(b, today)) - Number(isOverdue(a, today));
  if (overdue !== 0) return overdue;
  if (a.due_on !== b.due_on) return a.due_on < b.due_on ? -1 : 1;
  const rank = junctionRank(a.junction) - junctionRank(b.junction);
  if (rank !== 0) return rank;
  if (a.junction !== b.junction) return a.junction < b.junction ? -1 : 1;
  const meeting = compareMeeting(a, b) || compareNewApplicant(a, b);
  if (meeting !== 0) return meeting;
  if (a.key !== b.key) return a.key < b.key ? -1 : 1;
  return 0;
}

export interface TaskGroup {
  stage: StageId;
  label: string;
  tasks: FlowTask[];
  overdue: number;
  today: number;
}

/**
 * 工程ごとにまとめる。工程の順（STAGES）に並べ、行は 1 件も落とさない。
 * 行が無い工程は出さない。
 */
export function groupTasks(tasks: readonly FlowTask[], today: string): TaskGroup[] {
  const byStage = new Map<StageId, FlowTask[]>();
  for (const task of tasks) {
    const stage = stageOf(task.junction);
    const list = byStage.get(stage);
    if (list) list.push(task);
    else byStage.set(stage, [task]);
  }
  const groups: TaskGroup[] = [];
  for (const stage of STAGES) {
    const list = byStage.get(stage.id);
    if (!list || list.length === 0) continue;
    const sorted = [...list].sort((a, b) => compareTasks(a, b, today));
    const summary = summarize(sorted, today);
    groups.push({
      stage: stage.id,
      label: stage.label,
      tasks: sorted,
      overdue: summary.overdue,
      today: summary.today,
    });
  }
  return groups;
}

/**
 * 画面に並べる順: 期限切れと今日の分を一番上に 1 つにまとめ、残りを工程の順に並べる。
 * 期限切れも今日の分も無ければ、工程だけ。
 */
export function arrangeTasks(tasks: readonly FlowTask[], today: string): TaskGroup[] {
  const now = tasks
    .filter((task) => bucketOf(task, today) !== "later")
    .sort((a, b) => compareTasks(a, b, today));
  const later = groupTasks(
    tasks.filter((task) => bucketOf(task, today) === "later"),
    today,
  );
  if (now.length === 0) return later;
  const { overdue, today: due } = summarize(now, today);
  return [
    { stage: "now", label: "期限切れと今日の分", tasks: now, overdue, today: due },
    ...later,
  ];
}

/** 件数だけの行（中に入っている取引を、開いて並べられる）か。key の形は見張り役が決めている。 */
export function hasMembers(task: FlowTask): boolean {
  // 1 回の作業としてまとめた行（リストの配り直し・担当の付け直し。D248）は、開くと中のまとまりが並ぶ
  if (task.key.endsWith(":batch")) return true;
  return task.count !== null && /:(owner|holding|unit):/.test(task.key);
}

const CRM_TOP = "/app/crm";

/** 取引 1 件を CRM で開く URL。 */
export function dealAppUrl(dealId: string): string {
  return `${CRM_TOP}?deal=${encodeURIComponent(dealId)}`;
}

/** 行の「開く」の 1 つ。label は行き先の画面の名前 */
export interface TaskLink {
  href: string;
  label: string;
}

/** 行き先の画面の名前（同じ画面は、どの行からも同じ言葉にする）。 */
function linkLabel(url: string): string {
  const [path = "", query = ""] = url.split("?");
  const q = new URLSearchParams(query);
  if (path === "/app/job-copy") return "案件管理で開く";
  if (path !== CRM_TOP) return "画面を開く";
  if (q.get("list") === "winback") return "再契約の先の一覧を開く";
  if (q.get("crmMode") === "applicants") return "CRM の応募で開く";
  return q.has("deal") ? "CRM で開く" : "CRM の架電一覧で開く";
}

/**
 * 行の「開く」の行き先。URL はサーバー（links.rs）が行の形から決める。朝の知らせも同じ URL を使う。
 * 「やること」でこの行を開く URL は、この画面の中では要らないので出さない。
 */
export function taskLinks(task: FlowTask, isAdmin: boolean): TaskLink[] {
  const links: TaskLink[] = [];
  // 配る前のリストは、管理者ならリストの受け取りで配る案を作れる（画面を開けるのは管理者だけ）
  if (task.junction === "J03" && isAdmin) {
    links.push({ href: "/app/list-intake", label: "リストの受け取りを開く" });
  }
  if (task.app_url !== null && !/^\/app\/flow(?:\?|$)/.test(task.app_url)) {
    links.push({ href: task.app_url, label: linkLabel(task.app_url) });
  }
  if (task.junction === "J21b") {
    links.push({ href: "/app/job-copy?view=applicants", label: "応募の報告の一覧を開く" });
  }
  return links.map((link) => ({ ...link, href: withBack(link.href) }));
}

/**
 * 件数だけの行から開く架電一覧が、行の件数と合わない理由。一覧を開く行でなければ null。
 * 一覧には日数・次の予定の条件が付かない。
 */
export function listNote(task: FlowTask): string | null {
  // 再架電日が来た取引 (J04c・J04f・J04g) の並びは、担当者への通話も見て「かけた」を分けるので、件数が少し違う (D247)
  if (task.app_url?.startsWith(`${CRM_TOP}?list=recall`)) {
    return "件数は取引に残った電話の記録で数えています。開いた並びは担当者への通話も見るので、数が少し違うことがあります。";
  }
  if (!hasMembers(task) || !task.app_url?.startsWith(`${CRM_TOP}?`)) return null;
  return (
    "この一覧には、まだ日数がたっていない、先の予定が入っているなど、対象でない取引も入ります。対象の取引だけを見るときは「取引を並べる」を押してください。"
  );
}

/** 担当 1 人（管理者の「全員」を人で絞る欄）。 */
export interface Person {
  /** メール。担当が無い行は空 */
  email: string;
  name: string;
  rows: number;
}

/** 行を持っている人を、名前の順に（担当が無い行は最後）。 */
export function peopleOf(tasks: readonly FlowTask[]): Person[] {
  const byEmail = new Map<string, Person>();
  for (const task of tasks) {
    const email = task.assignee_email ?? "";
    const person = byEmail.get(email) ?? {
      email,
      name: task.assignee_name ?? (email === "" ? "担当なし" : email),
      rows: 0,
    };
    person.rows += 1;
    byEmail.set(email, person);
  }
  return [...byEmail.values()].sort(
    (a, b) =>
      Number(a.email === "") - Number(b.email === "") || a.name.localeCompare(b.name, "ja"),
  );
}

/** 同じ人・同じ番号の行がこの数を超えたら、1 行にたたむ（朝の知らせも同じ数）。 */
export const FOLD_OVER = 5;

/** 「前から残っている分」の行の、種類の名前の終わり（Rust の `OLD_LABEL`）。2 件からたたむ。 */
const OLD_LABEL = "（前から残っている分）";

/** たたんだ 1 行。 */
export interface TaskFold {
  key: string;
  /** 商談の近い順（商談の日が無い行は後ろ、同じなら元の並び） */
  tasks: FlowTask[];
  /** 今日から先で一番近い商談の日 */
  nextMeeting: string | null;
  overdue: number;
  today: number;
}

export type TaskLine = { kind: "task"; task: FlowTask } | { kind: "fold"; fold: TaskFold };

/**
 * 並べ終えた行を、同じ人・同じ番号で 5 件を超えた分だけ 1 行にたたむ（前から残っている分は 2 件から）。
 * たたんだ行は、その中で一番上だった行の所に出す。行は落とさない。
 */
export function foldTasks(sorted: readonly FlowTask[], today: string): TaskLine[] {
  // 種類の名前も鍵に入れる（MTG を開いた行「…（結果を入れる）」とまだの行を 1 行に混ぜない。D181）
  const foldKey = (task: FlowTask) =>
    `${task.junction}\u0000${task.junction_label}\u0000${task.assignee_email ?? ""}`;
  const byKey = new Map<string, FlowTask[]>();
  for (const task of sorted) {
    const list = byKey.get(foldKey(task));
    if (list) list.push(task);
    else byKey.set(foldKey(task), [task]);
  }
  const lines: TaskLine[] = [];
  const placed = new Set<string>();
  for (const task of sorted) {
    const key = foldKey(task);
    const same = byKey.get(key) ?? [];
    if (same.length <= (task.junction_label.endsWith(OLD_LABEL) ? 1 : FOLD_OVER)) {
      lines.push({ kind: "task", task });
      continue;
    }
    if (placed.has(key)) continue;
    placed.add(key);
    const tasks = [...same].sort((a, b) => compareMeeting(a, b) || compareNewApplicant(a, b));
    const summary = summarize(tasks, today);
    lines.push({
      kind: "fold",
      fold: {
        key,
        tasks,
        nextMeeting:
          tasks.find((t) => t.meeting_on !== undefined && t.meeting_on >= today)?.meeting_on ??
          null,
        overdue: summary.overdue,
        today: summary.today,
      },
    });
  }
  return lines;
}

/** 担当の決まり方（画面に文字で出す 3 つ）。 */
export type AssigneeState = "confirmed" | "candidate" | "fallback";

/**
 * 担当の決まり方。
 * `"candidate"` は「担当は候補」、`"fallback"`（または `assignee_missing`）は「担当が決まっていない」。
 * `"deal_field"` は取引の項目で決めた担当なので、印は出さない。
 */
export function assigneeState(task: FlowTask): AssigneeState {
  const source = task.assignee_source;
  if (source === "fallback" || task.assignee_missing) return "fallback";
  if (source === "candidate") return "candidate";
  return "confirmed";
}

/** 担当が決まっていない行だけ（管理者の「担当が決まっていない」用）。 */
export function unassignedOnly(tasks: readonly FlowTask[]): FlowTask[] {
  return tasks.filter((task) => assigneeState(task) === "fallback");
}

/** 動かし始める前から残っている「やること」の 1 まとまり（決まりごと・種類の名前ごと・担当ごと）。 */
export interface CarriedGroup {
  key: string;
  junction: string;
  label: string;
  /** 担当の名前。決まりごとにまとめたときは「3 人」のような人数 */
  assignee: string;
  /** 件数（まとめた行は中の件数を足す） */
  count: number;
  tasks: FlowTask[];
}

/**
 * 応答の `carried`（動かし始める前から残っているもの）を、決まりごと・担当ごとの 1 行にまとめる。
 * `byPerson` が false なら、担当を分けずに決まりごとの 1 行にする（管理者の「全員」）。
 * 工程の順・番号の順に並べ、行は落とさない。
 */
export function groupCarried(carried: readonly FlowTask[], byPerson = true): CarriedGroup[] {
  const byKey = new Map<string, CarriedGroup>();
  for (const task of carried) {
    const assignee = task.assignee_name ?? task.assignee_email ?? "担当が決まっていない";
    // 種類の名前も鍵に入れる (済みの MTG とまだの MTG を 1 つにまとめず、見出しを最初の 1 件の名前にしない。D181)
    const key = byPerson
      ? `${task.junction}\u0000${task.junction_label}\u0000${task.assignee_email ?? ""}`
      : `${task.junction}\u0000${task.junction_label}`;
    const group = byKey.get(key) ?? {
      key,
      junction: task.junction,
      label: task.junction_label,
      assignee,
      count: 0,
      tasks: [],
    };
    group.count += task.count ?? 1;
    group.tasks.push(task);
    byKey.set(key, group);
  }
  if (!byPerson) {
    for (const group of byKey.values()) {
      group.assignee = `${formatCount(peopleOf(group.tasks).length)} 人`;
      group.tasks.sort((a, b) =>
        (a.assignee_name ?? "").localeCompare(b.assignee_name ?? "", "ja"),
      );
    }
  }
  const stageRank = (junction: string) => STAGES.findIndex((s) => s.id === stageOf(junction));
  // 中は、契約の満了が近い順（満了日の無い行は後ろ。D249）
  const ends = (task: FlowTask) => task.ends_on ?? "9999";
  for (const group of byKey.values()) {
    group.tasks.sort((a, b) => (ends(a) === ends(b) ? 0 : ends(a) < ends(b) ? -1 : 1));
  }
  return [...byKey.values()].sort(
    (a, b) =>
      stageRank(a.junction) - stageRank(b.junction) ||
      junctionRank(a.junction) - junctionRank(b.junction) ||
      a.assignee.localeCompare(b.assignee, "ja"),
  );
}

/** 満了がこの日数以内の「前から残っているもの」を、先に出す（D249） */
export const ENDING_DAYS = 30;

/**
 * 「前から残っているもの」を、契約の満了まで 30 日以内の分（満了の近い順）と、ほかに分ける。
 * 満了日を過ぎた分も、30 日以内の側に入れる。
 */
export function splitEnding(
  carried: readonly FlowTask[],
  today: string,
): { ending: FlowTask[]; rest: FlowTask[] } {
  const last = new Date(Date.parse(`${today}T00:00:00Z`) + ENDING_DAYS * 86_400_000)
    .toISOString()
    .slice(0, 10);
  const soon = (task: FlowTask) => task.ends_on !== undefined && task.ends_on <= last;
  return {
    ending: carried
      .filter(soon)
      .sort((a, b) => ((a.ends_on ?? "") < (b.ends_on ?? "") ? -1 : a.ends_on === b.ends_on ? 0 : 1)),
    rest: carried.filter((task) => !soon(task)),
  };
}

/** 読めたうえで書いている注意。確かめられていないものには数えない。 */
const CONFIRMED_NOTES = [
  /日より前から止まっている取引が.*件あります/,
  /「再契約の先」の一覧と同じ決まりで、架電禁止/,
  /日を過ぎた(取引|応募)が .*件あります/,
  /期限の新しい欄が無い/,
  /作成日から数えています/,
  /保存された決まりの表が読めないので/,
  /「済み」の印をまだ読めていません/,
  /1 人の量を減らす分け方・まとめ方が効いていません/,
];

/**
 * まだ確かめられていないものの種類の数。注意書きの見出し（「…」:）ごとに 1 つと数える。
 * `unread_rules` には、アプリの中の計算から受け取る決まりと、担当ごとの件数の決まりが入らないので、注意書きも見る。
 * 知らない書き方の注意は、確かめられていない側に数える（「やることはありません」と言い切らないため）。
 */
export function unconfirmedKinds({
  problems,
  unread_rules,
}: Pick<FlowTasksResponse, "problems" | "unread_rules">): number {
  const kinds = new Set(
    problems
      .filter((problem) => !CONFIRMED_NOTES.some((note) => note.test(problem)))
      .map((problem) => /^「(.+?)」:/.exec(problem)?.[1] ?? problem),
  );
  return Math.max(kinds.size, unread_rules);
}

/** 件数に桁の区切りを入れる（1234 → 1,234） */
export function formatCount(n: number): string {
  return n.toLocaleString("ja-JP");
}

/** サーバーの理由の文。無ければ fallback。 */
export function errorText(error: ApiError, fallback: string): string {
  if (error instanceof ApiHttpError) {
    const body = error.body as { message?: unknown } | null | undefined;
    if (typeof body?.message === "string") return body.message;
  }
  return fallback;
}
