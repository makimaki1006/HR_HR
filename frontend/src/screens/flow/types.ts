// やること（/app/flow）の応答の形。
//
// 1-1（流れの見張り役）の `FlowTasksResponse` / `FlowTask` と同じ形を、1-1 のマージ前に
// 画面のフォルダの中に置いて使う。1-1 が入ったら `frontend/src/generated/FlowTask.ts` /
// `FlowTasksResponse.ts`（ts-rs の生成物）に差し替え、ここは消す。
// 項目の追加・削除は 1-1 の型に合わせて直すこと。

/** 対象の HubSpot オブジェクト。応募（0-421）は応募者の名前・電話を出さない。 */
export type FlowObjectType = "deal" | "applicant";

/** 担当の決まり方。 */
export type FlowAssigneeSource = "confirmed" | "candidate" | "deal_field" | "fallback";

/** 「やること」1 行。 */
export interface FlowTask {
  /** 決まりID + 取引/応募ID + 始まりの時刻（同じ「やること」は同じ key）。 */
  key: string;
  /** つなぎ目の番号（"J06"）。 */
  junction: string;
  /** 決まりの表の見出し（設定で変えられる）。 */
  junction_label: string;
  /** 前の工程の名前（例「BPO がアポを取った」）。 */
  step_from: string;
  /** やること（文面は設定）。 */
  action: string;
  assignee_email: string | null;
  assignee_name: string | null;
  /** 役割の対応が空で fallback に出した。 */
  assignee_missing: boolean;
  /**
   * 担当の決まり方。応答に無いことがあるので、無いときは `"confirmed"` と読む。
   * `"candidate"` は「担当は候補」、`"fallback"` は「担当が決まっていない」。
   */
  assignee_source?: FlowAssigneeSource;
  /** 下書きが添えてあるか。応答に無いときは false と読む。下書きを開く所は後の PR で足す。 */
  has_draft?: boolean;
  object_type: FlowObjectType;
  object_id: string;
  /** 取引名（応募は「応募」と番号だけ。応募者の名前は出さない）。 */
  title: string;
  /** 始まりの日時。 */
  started_at: string;
  /** 期限の日（YYYY-MM-DD）。 */
  due_on: string;
  /** 期限を過ぎた営業日（過ぎていなければ 0）。 */
  overdue_days: number;
  /** 集計の決まり（J03・J04）の件数。 */
  count: number | null;
  can_mark_done: boolean;
  /** HUBSPOT_PORTAL_ID とオブジェクト ID から作る。 */
  hubspot_url: string;
  /** 案件管理・CRM の該当ページ。 */
  app_url: string | null;
}

/** `GET /api/flow/tasks` の応答。 */
export interface FlowTasksResponse {
  /** 最後に回り終えた時刻（ISO、JST）。 */
  as_of: string;
  /** 2 周回分より古い。 */
  stale: boolean;
  enabled: boolean;
  /** 読めなかった決まり・名前の合わないステージ（人に見せる文）。 */
  problems: string[];
  tasks: FlowTask[];
}
