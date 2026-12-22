import type { ReactNode } from 'react';
import type { ListingMove } from '../../generated/ListingMove';
import type { ListingMoveDeal } from '../../generated/ListingMoveDeal';
import type { ListingMoves } from '../../generated/ListingMoves';
import type { ListingSource } from '../../generated/ListingSource';
import type { ChangedDeal, RecentChangesResponse } from './RecentChangesCard';
import { formatDateJst, formatDateTimeJst } from './format';
import { CountLine } from './OwnerTodo';
import { CloseListButton } from './Pressable';
import { ReportFreshness } from './ReportFreshness';
import { useRevealOnMount } from './revealList';

export type MoveKey = 'moves_published' | 'moves_ended' | 'moves_returned' | 'moves_zero';
const titles: Record<MoveKey, string> = { moves_published: '新しく掲載', moves_ended: '掲載が終わった', moves_returned: '掲載中に戻った', moves_zero: '掲載中が0件になった案件' };
const keys = Object.keys(titles) as MoveKey[];
const mediaNames: Record<ListingSource['media'], string> = { hrh: 'HRハッカー', airwork: 'AirWork', reclogi: 'リクロジ', jobgear: 'アイデム', bruru: 'ブルル' };
const endLabels = { pending: '確認待ち', confirmed: '確定', unknown: '分からない' } as const;

/** 掲載の動きの数え方（「数え方を見る」に足す）。 */
export function ListingMovesRule({ moves }: { moves: ListingMoves | null | undefined }) {
  return <li>掲載の動き（直近7日）：HRハッカーと AirWork の求人の状態が変わった記録を、納品管理の案件に結び付く求人だけで数えます。日時は変化を記録した時刻で、媒体で実際に変わったのはそれより前のことがあります。掲載が終わった求人は、記録から{moves?.confirm_hours ?? 48}時間は「確認待ち」、その後も媒体の取得が続いていて終了のままなら「確定」です。媒体の取得が止まっている間は「分からない」にします。14日以内に掲載中へ戻った求人は「掲載中に戻った」に移します。</li>;
}

function sourceText(source: ListingSource): string {
  const seen = source.last_seen ? `最後に見た日 ${formatDateJst(source.last_seen).slice(5)}` : '見た記録なし';
  if (source.state === 'stopped') return `分からない（取得が止まっています。${seen}）`;
  if (source.state === 'no_end_check') return '分からない（掲載が終わったかを確かめていません）';
  if (source.state === 'not_tracked') return `変化は分からない（${seen}。前の日との比較はしていません）`;
  return seen;
}

/** 掲載の動き（直近7日）。件数の札・選んだ一覧・媒体ごとの最後に見た日。 */
export function ListingMovesBlock({ data, openKey, onToggle, onOpenDeal, onOpenListing }: { data: RecentChangesResponse; openKey: string | null; onToggle: (key: MoveKey | null) => void; onOpenDeal: (deal: ChangedDeal) => void; onOpenListing: (id: string) => void }) {
  const moves = data.status === 'ready' ? data.moves : undefined;
  // この表示を知らない応答（古い画面の控えなど）では何も出さない。
  if (data.status === 'ready' && moves === undefined) return null;
  const main = moves?.sources.filter(source => source.media === 'hrh' || source.media === 'airwork') ?? [];
  // この担当の掲載中の求人がある媒体が止まっていれば、0件でも「変化なし」とは言えない。
  const unknown = main.length > 0 && (main.every(source => source.state === 'stopped') || main.some(source => source.state === 'stopped' && (source.live ?? 0) > 0));
  const count = (n: number) => unknown && n === 0 ? '分からない' : n;
  const waiting = data.status === 'failed' || (data.status === 'ready' && data.refresh_failed) ? '取得できませんでした' : '集計中';
  const counts: Record<MoveKey, number | string> = moves
    ? { moves_published: count(moves.published.length), moves_ended: count(moves.ended.length), moves_returned: count(moves.returned.length), moves_zero: count(moves.zero_deals.length) }
    : { moves_published: waiting, moves_ended: waiting, moves_returned: waiting, moves_zero: waiting };
  const open = keys.find(key => key === openKey);
  return <div className="jh-moves">
    <CountLine label="掲載の動き（直近7日）" items={keys.map(key => ({ key, label: titles[key], count: counts[key] }))} openKey={openKey} onToggle={key => { onToggle(openKey === key ? null : key as MoveKey); }} />
    {moves && <ul className="jh-sources" aria-label="媒体ごとの最後に見た日">{moves.sources.map(source => <li key={source.media} className={source.state === 'ok' ? '' : 'jh-source-unknown'}>
      {source.state !== 'ok' && <span aria-hidden="true">？ </span>}<strong>{mediaNames[source.media]}</strong> {sourceText(source)}
      {source.state === 'ok' && source.unseen > 0 && `・掲載中 ${String(source.live ?? 0)}件のうち ${String(source.unseen)}件は${String(moves.unseen_days)}日以上、媒体の一覧で見ていません`}
    </li>)}</ul>}
    {open && <MovesList key={open} data={data} open={open} moves={moves} waiting={waiting} unknown={unknown} onClose={() => { onToggle(null); }} onOpenDeal={onOpenDeal} onOpenListing={onOpenListing} />}
  </div>;
}

function MovesList({ data, open, moves, waiting, unknown, onClose, onOpenDeal, onOpenListing }: { data: RecentChangesResponse; open: MoveKey; moves: ListingMoves | null | undefined; waiting: string; unknown: boolean; onClose: () => void; onOpenDeal: (deal: ChangedDeal) => void; onOpenListing: (id: string) => void }) {
  const reveal = useRevealOnMount();
  const title = titles[open];
  const rows = !moves ? [] : open === 'moves_published' ? moves.published : open === 'moves_ended' ? moves.ended : open === 'moves_returned' ? moves.returned : [];
  const total = open === 'moves_zero' ? moves?.zero_deals.length ?? 0 : rows.length;
  const notes: Record<MoveKey, string> = {
    moves_published: '初めて取り込んだときに掲載中だった求人も含みます。',
    moves_ended: `「確認待ち」は、終了と記録してから${String(moves?.confirm_hours ?? 48)}時間以内か、その後も終了のままかをまだ確かめられていない求人です。媒体の一覧から一時的に消えただけで、戻ることがあります。`,
    moves_returned: '終了と記録したあと、14日以内に掲載中へ戻った求人です。終了の取り消しとして扱います。',
    moves_zero: '契約中の案件のうち、直近7日に最後の掲載中の求人が終わった案件です。',
  };
  return <section ref={reveal} className="jh-list" aria-label={`${title}の一覧`}>
    <div className="jh-list-head"><h3>{title}{moves && !(unknown && total === 0) ? `（${String(total)}件）` : ''}</h3><CloseListButton label={`${title}の一覧`} onClick={onClose} /></div>
    <p className="jh-note">{notes[open]}{unknown && total > 0 ? '取得が止まっている媒体の、止まった後の変化は入っていません。' : ''}</p>
    {data.status === 'ready' && <ReportFreshness builtAt={data.built_at} stale={data.stale} refreshing={data.refreshing} />}
    {!moves ? <p role="status">{waiting}</p>
      : total === 0 ? <p>{unknown ? '媒体の取得が止まっているため、分かりません。' : open === 'moves_zero' ? '該当する案件はありません。' : '該当する求人はありません。'}</p>
        : open === 'moves_zero' ? <Table heads={['記録した日時', '会社', '案件名', '終わった求人', '終了の確かさ']}>
          {moves.zero_deals.map(row => <tr key={row.deal.id}><td className="jh-nowrap">{formatDateTimeJst(row.at, '—')}</td><td>{row.deal.company ?? '—'}</td><th scope="row"><DealButton deal={row.deal} onOpenDeal={onOpenDeal} /></th><td>{row.ended}件</td><td><EndChip state={row.end_state} /></td></tr>)}
        </Table>
          : <Table heads={['記録した日時', '会社', '案件名', '求人名', '媒体', open === 'moves_ended' ? '終了の確かさ' : '状態', 'これまでの動き']}>
            {rows.map(row => <MoveRow key={row.id} row={row} open={open} onOpenDeal={onOpenDeal} onOpenListing={onOpenListing} />)}
          </Table>}
  </section>;
}
function Table({ heads, children }: { heads: string[]; children: ReactNode }) {
  return <div className="jh-scroll"><table><thead><tr>{heads.map(head => <th key={head} scope="col">{head}</th>)}</tr></thead><tbody>{children}</tbody></table></div>;
}
function DealButton({ deal, onOpenDeal }: { deal: ListingMoveDeal; onOpenDeal: (deal: ChangedDeal) => void }) {
  return <button type="button" className="jc-go" onClick={() => { onOpenDeal(deal); }}>{deal.name ?? '案件名なし'}</button>;
}
function EndChip({ state }: { state: keyof typeof endLabels }) {
  return <span className={`jh-end jh-end-${state}`}>{state === 'pending' ? '… ' : state === 'unknown' ? '？ ' : ''}{endLabels[state]}</span>;
}
function MoveRow({ row, open, onOpenDeal, onOpenListing }: { row: ListingMove; open: MoveKey; onOpenDeal: (deal: ChangedDeal) => void; onOpenListing: (id: string) => void }) {
  return <tr>
    <td className="jh-nowrap">{formatDateTimeJst(row.at, '—')}</td>
    <td>{[...new Set(row.deals.map(deal => deal.company ?? '—'))].join('・')}</td>
    <td>{row.deals.map((deal, index) => <span key={deal.id}>{index > 0 && '・'}<DealButton deal={deal} onOpenDeal={onOpenDeal} /></span>)}</td>
    <th scope="row"><button type="button" className="jc-go" onClick={() => { onOpenListing(row.id); }}>{row.title ?? '求人名なし'}</button></th>
    <td className="jh-nowrap">{row.media ? mediaNames[row.media] : '—'}</td>
    <td className="jh-nowrap">{row.end_state ? <EndChip state={row.end_state} /> : open === 'moves_returned' ? '終了を取り消し' : row.first_seen ? '初めて取り込み' : '掲載開始'}</td>
    <td><ol className="jh-steps">{row.steps.map(step => <li key={step.at + step.label}>{formatDateTimeJst(step.at, '—').slice(5)} {step.label}</li>)}</ol></td>
  </tr>;
}
