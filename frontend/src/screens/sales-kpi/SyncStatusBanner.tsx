// 営業KPI: シートの日次の更新が済んでいないときだけ、画面上部に出す。旧画面の #syncstatus と同じ DOM・文言。
import { syncStatus } from "./syncStatus";

export function SyncStatusBanner({
  meta,
}: {
  meta: Record<string, string> | null | undefined;
}) {
  const s = syncStatus(meta);
  if (s === null) return null;
  return (
    <div className="hsstatus stale" id="syncstatus" role="status">
      <div className="hs-head">{s.head}</div>
      {s.sub !== null ? <div className="hs-sub">{s.sub}</div> : null}
    </div>
  );
}
