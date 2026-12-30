// 土台の止まりの見張り（2-14）の表。管理者だけ（API が管理者以外に 403 を返すので、そのときは何も出さない）。
// 読むだけ。止まったものを動かすボタンは作らない（D04）。
//
// - 「止まっている」「最後の実行が失敗」「見られなかった」「設定が無くて見張れていない」「止めてある」を、
//   印と文字で分けて出す（色だけに頼らない）。「止めてある」は別の表に分ける。
// - Mac の毎朝の回の行は、オーナーにだけ出す（ほかの管理者には「オーナーにだけ出します」と 1 行）。
import { useEffect, useState } from "react";
import { apiGet } from "../../api/client";
import { formatDateTimeJst } from "../job-copy/format";
import type { WatchResponse } from "../../generated/WatchResponse";
import type { WatchRow } from "../../generated/WatchRow";
import type { WatchState } from "../../generated/WatchState";

const STATE_LABEL: Record<WatchState, string> = {
  stopped: "▲ 止まっている",
  failed: "▲ 最後の実行が失敗",
  quota_out: "▲ 無料の枠が切れて動いていない",
  unseen: "？ 見られなかった",
  not_configured: "－ 設定が無くて見張れていない",
  expected_off: "■ 止めてある",
  ok: "○ 動いている",
};

/** 並び: 止まっているもの → 失敗 → 見られなかった → 設定が無い → 止めてある → 動いている */
const ORDER: WatchState[] = [
  "stopped",
  "failed",
  "quota_out",
  "unseen",
  "not_configured",
  "expected_off",
  "ok",
];

export function sortRows(rows: readonly WatchRow[]): WatchRow[] {
  return [...rows].sort(
    (a, b) => ORDER.indexOf(a.state) - ORDER.indexOf(b.state),
  );
}

function Rows({ rows }: { rows: readonly WatchRow[] }) {
  return (
    <div className="flow-scroll">
      <table className="flow-table">
        <thead>
          <tr>
            <th>状態</th>
            <th>土台</th>
            <th>名前</th>
            <th>最後に動いた</th>
            <th>止まって</th>
            <th>補足</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr key={`${r.source}/${r.name}`} data-state={r.state}>
              <td className="flow-nowrap">{STATE_LABEL[r.state]}</td>
              <td className="flow-nowrap">{r.source}</td>
              <td>{r.name}</td>
              <td className="flow-nowrap">
                {r.last_at ? formatDateTimeJst(r.last_at, "—") : "—"}
              </td>
              <td className="flow-num">
                {r.stopped_days === null ? "—" : `${String(r.stopped_days)} 日`}
              </td>
              <td>{r.note}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function WatchTable({ data }: { data: WatchResponse }) {
  const rows = sortRows(data.rows);
  const off = rows.filter((r) => r.state === "expected_off");
  const minutes = data.actions_minutes;
  return (
    <section className="flow-watch" id="watch" aria-label="土台の止まりの見張り">
      <h2 className="flow-watch-title">土台の止まりの見張り（管理者だけ）</h2>
      <p className="jc-notice">
        {formatDateTimeJst(data.checked_at, "時刻不明")} に確かめました。
        GitHub を最後に読んだのは{" "}
        {data.github_read_at
          ? formatDateTimeJst(data.github_read_at, "時刻不明")
          : "まだです（今日の分を読めていません）"}
        。
      </p>
      {minutes && (
        <p
          className={
            minutes.minutes > minutes.alert_at ? "jc-error" : "jc-notice"
          }
        >
          GitHub Actions の {minutes.month} の実行時間: {minutes.minutes} 分
          {minutes.partial ? " 以上（途中まで）" : ""}（知らせる線 {minutes.alert_at} 分）
        </p>
      )}
      {data.hidden_owner_only > 0 && (
        <p className="jc-notice">
          Mac の毎朝の回の結果は、オーナーにだけ出します。
        </p>
      )}
      <Rows rows={rows.filter((r) => r.state !== "expected_off")} />
      {off.length > 0 && (
        <>
          <h3 className="flow-watch-title">止めてあるもの（知らせません）</h3>
          <Rows rows={off} />
        </>
      )}
    </section>
  );
}

/** 管理者のときだけ読む。管理者でない・読めないときは何も出さない（やることの画面は止めない）。 */
export function Watch({ isAdmin }: { isAdmin: boolean }) {
  const [data, setData] = useState<WatchResponse | null>(null);
  useEffect(() => {
    if (!isAdmin) return;
    const controller = new AbortController();
    void apiGet<WatchResponse>("/api/flow/watch", {
      signal: controller.signal,
    }).then((result) => {
      // 形が違う応答（古い版の API など）は出さない
      if (!controller.signal.aborted && result.ok && Array.isArray(result.data.rows)) {
        setData(result.data);
      }
    });
    return () => {
      controller.abort();
    };
  }, [isAdmin]);
  if (!isAdmin || data === null) return null;
  return <WatchTable data={data} />;
}
