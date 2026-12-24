import './contract-count-mark.css';

/** 契約の回数（初回・N回目）と再契約の印。案件名の横に出す。回数は売上回数、再契約は契約種別から決まる。 */
export function contractCountText(count: number | null | undefined): string | null {
  return typeof count === 'number' && Number.isFinite(count) && count >= 1 ? (count === 1 ? '初回' : `${String(count)}回目`) : null;
}

export function ContractCountMark({ count, recontract }: { count?: number | null | undefined; recontract?: boolean | undefined }) {
  const text = contractCountText(count);
  if (!text && !recontract) return null;
  return <>{text && <span className={`cc-mark ${count === 1 ? 'cc-first' : 'cc-nth'}`}>{text}</span>}{recontract && <span className="cc-mark cc-re">再契約</span>}</>;
}
