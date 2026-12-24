// 営業KPI: シートの日次の更新 (朝 6:30・夕方 18:00) が済んでいないことを画面上部に出す (2026-12-23)。
// `meta` の「架電の取得時刻」(朝・夕方とも、書き終えたときに進む) と「同期の失敗」だけで決める。
// 同期の設定が足りない・処理が落ちた・Actions が止まったなど、取得条件が書かれない場合も出る。
// 旧画面 templates/tabs/sales_kpi.html の `syncStatus` と同じ文言・同じ条件。
// 時刻は `yyyy-MM-dd HH:mm` (JST) の文字列で比べる。実行環境の TZ に左右されないよう、今の時刻は JST に直す。

export interface SyncStatus {
  head: string;
  sub: string | null;
}

/** 便の時刻からこの分が過ぎても済んでいなければ出す (失敗すると 15 分おきに 3 回まで試すため) */
export const SYNC_GRACE_MIN = 90;

type MetaLike = Record<string, unknown> | null | undefined;

const pad = (n: number) => String(n).padStart(2, "0");

/** 日本時間の `yyyy-MM-dd HH:mm` と曜日 (0 = 日曜) */
function jst(t: number): { stamp: string; day: string; wd: number } {
  const d = new Date(t + 9 * 3600_000);
  const day =
    String(d.getUTCFullYear()) +
    "-" +
    pad(d.getUTCMonth() + 1) +
    "-" +
    pad(d.getUTCDate());
  return {
    stamp: day + " " + pad(d.getUTCHours()) + ":" + pad(d.getUTCMinutes()),
    day,
    wd: d.getUTCDay(),
  };
}

const isStamp = (v: unknown): v is string =>
  typeof v === "string" && /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/.test(v);

/** いまより前で、締め切り (便の時刻 + 90 分) を過ぎた一番新しい便。 */
function expectedSlot(
  now: number,
): { at: string; day: string; evening: boolean } | null {
  let best: { at: string; day: string; evening: boolean } | null = null;
  for (let back = 0; back <= 3; back++) {
    const base = jst(now - back * 86400_000);
    const slots: [number, number, boolean][] = [];
    if (base.wd !== 0) slots.push([6, 30, false]);
    if (base.wd !== 0 && base.wd !== 6) slots.push([18, 0, true]);
    for (const [h, m, evening] of slots) {
      const at = base.day + " " + pad(h) + ":" + pad(m);
      const deadline = jst(
        Date.parse(base.day + "T" + pad(h) + ":" + pad(m) + ":00+09:00") +
          SYNC_GRACE_MIN * 60_000,
      ).stamp;
      if (deadline <= jst(now).stamp && (best === null || at > best.at))
        best = { at, day: base.day, evening };
    }
    if (best !== null) break;
  }
  return best;
}

export function syncStatus(
  meta: MetaLike,
  now: number = Date.now(),
): SyncStatus | null {
  if (meta === null || meta === undefined || typeof meta !== "object")
    return null;
  const slot = expectedSlot(now);
  if (slot === null) return null;
  const last = meta["架電の取得時刻"];
  if (isStamp(last) && last >= slot.at) return null;
  const today = jst(now).day;
  const which = slot.evening ? "夕方" : "朝";
  const when =
    slot.day === today
      ? "今日"
      : String(Number(slot.day.slice(5, 7))) +
        "/" +
        String(Number(slot.day.slice(8, 10)));
  const fail = meta["同期の失敗"];
  return {
    head:
      when +
      "の" +
      which +
      "の更新が済んでいません（最後に済んだのは " +
      (isStamp(last) ? last : "記録なし") +
      "）",
    sub:
      (typeof fail === "string" && fail.trim() !== ""
        ? "最後の失敗: " + fail.trim() + "。"
        : "") + "架電・週次などの数字は最後に済んだ時点のものです。",
  };
}
