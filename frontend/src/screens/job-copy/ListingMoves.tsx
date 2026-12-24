import type { ReactNode } from 'react';
import type { ListingMove } from '../../generated/ListingMove';
import type { ListingMoveDeal } from '../../generated/ListingMoveDeal';
import type { ListingMoves } from '../../generated/ListingMoves';
import type { ListingSource } from '../../generated/ListingSource';
import type { ListingZeroDeal } from '../../generated/ListingZeroDeal';
import type { ChangedDeal, RecentChangesResponse } from './RecentChangesCard';
import { formatDateJst, formatDateTimeJst } from './format';
import { CountLine } from './OwnerTodo';
import { useConsultingTester } from '../../shell/consultingTester';
import { CloseListButton } from './Pressable';
import { ReportFreshness } from './ReportFreshness';
import { useRevealOnMount } from './revealList';

export type MoveKey = 'moves_zero' | 'moves_ended' | 'moves_swapped' | 'moves_published' | 'moves_returned';
const titles: Record<MoveKey, string> = { moves_zero: '数えている媒体で掲載中が0件になった案件', moves_ended: '掲載が終わった（代わりの求人なし）', moves_swapped: '載せ替え・入れ替え', moves_published: '新しく掲載', moves_returned: '掲載中に戻った' };
/** 担当が確かめるもの。先に出し、少なければ押さなくても一覧を出す。 */
const checkKeys: MoveKey[] = ['moves_zero', 'moves_ended'];
const otherKeys: MoveKey[] = ['moves_swapped', 'moves_published', 'moves_returned'];
const SHORT_LIST = 10;
/** 求人が案件に結び付いていて、掲載中の数を数えられる媒体。 */
const countedMedia = 'HRハッカー・AirWork・リクロジ';
const keys = [...checkKeys, ...otherKeys];
const mediaNames: Record<ListingSource['media'], string> = { hrh: 'HRハッカー', airwork: 'AirWork', reclogi: 'リクロジ', jobgear: 'アイデム', bruru: 'ブルル' };
const endLabels = { pending: '確認待ち', confirmed: '確定', unknown: '分からない' } as const;

/** 掲載の動きの数え方（「数え方を見る」に足す）。 */
export function ListingMovesRule({ moves }: { moves: ListingMoves | null | undefined }) {
  if (!useConsultingTester()) return null;
  return <li>掲載の動き（直近7日）：HRハッカーと AirWork の求人の状態が変わった記録を、契約中の案件に結び付く求人だけで数えます。日時は変化を記録した時刻で、媒体で実際に変わったのはそれより前のことがあります。掲載が終わった求人のうち、同じ求人名・同じ場所の別の番号の求人が掲載中のもの（載せ替え）と、前後48時間以内に同じ案件・同じ媒体で、同じ市区町村・近い職種の別の求人を掲載したもの（入れ替え）は分けて数えます。職種は求人名から見分け、決めきれないものは代わりの求人なしに入れます。「継続済」の案件は、同じ会社に次の契約の案件があればその案件の求人として数え、次の案件も解約済なら数えません。次の案件が無ければ契約中とみなします。終わったことは、媒体の記録に非公開・未掲載と書いてあれば「確定」です。媒体の一覧から消えただけのときは、{moves?.confirm_hours ?? 48}時間は「確認待ち」、その後も終了のままなら「確定」、取得できていなければ「分からない」にします。終わってから14日以内に掲載中へ戻った求人は「掲載中に戻った」に移します。掲載中が0件かは{countedMedia}の求人で数え、アイデム・ブルルなど案件に結び付いていない媒体は入りません。HRハッカーと AirWork の両方の番号を持つ求人と、求人の一覧を読み込んだ後に増えた求人も入りません。</li>;
}

const monthDay = (day: string) => formatDateJst(day).slice(5);
function sourceText(source: ListingSource): string {
  const seen = source.last_seen ? monthDay(source.last_seen) : null;
  const companies = source.stopped_companies.length ? `：${source.stopped_companies.slice(0, 5).join('、')}${source.stopped_companies.length > 5 ? `ほか${String(source.stopped_companies.length - 5)}社` : ''}` : '';
  const manual = '掲載の変化は媒体の管理画面で確かめてください';
  switch (source.state) {
    case 'stopped': return `${seen ? `${seen} を最後に` : ''}取得できていません${companies}。${manual}`;
    case 'partial': return `${seen ?? '—'} に確認。${String(source.accounts ?? 0)}アカウントのうち${String(source.stopped)}つは取得できていません（${source.stopped_last_seen ? `いちばん長い所は ${monthDay(source.stopped_last_seen)} が最後` : '取得の記録なし'}）${companies}`;
    case 'not_tracked': return `${seen ?? '—'} に確認。前の日との比較はしていません${source.stopped > 0 ? `。${String(source.stopped)}社は取得できていません` : ''}`;
    case 'unread': return `${seen ? `${seen} に確認。その後は` : ''}確かめられませんでした。${manual}`;
    case 'checking': return '確認しています';
    case 'ok': return `${seen ?? '—'} に確認`;
  }
}
/** リクロジは状態の記録が更新されないので、求人ページの有無で見る。 */
const goneText = (source: ListingSource) => source.pages_gone > 0 ? `・${String(source.pages_gone)}件は求人ページがもうありません（記録は掲載中のまま。掲載中の数には入れていません）` : '';

/** 掲載の動きがまだ揃っていない（時間をおいて読み直す）。 */
export function movesPending(moves: ListingMoves | null | undefined): boolean {
  return !!moves && (moves.zero_deals === null || moves.sources.some(source => source.state === 'checking'));
}

/** 掲載の動き（直近7日）。件数の札・選んだ一覧・媒体ごとの最後に見た日。 */
export function ListingMovesBlock(props: BlockProps) {
  return useConsultingTester() ? <Block {...props} /> : null;
}
interface BlockProps { data: RecentChangesResponse; openKey: string | null; onToggle: (key: MoveKey | null) => void; onOpenDeal: (deal: ChangedDeal) => void; onOpenListing: (id: string) => void }
function Block({ data, openKey, onToggle, onOpenDeal, onOpenListing }: BlockProps) {
  const moves = data.status === 'ready' ? data.moves : undefined;
  // この表示を知らない応答（古い画面の控えなど）では何も出さない。
  if (data.status === 'ready' && moves === undefined) return null;
  // 取得が止まっている所があれば、0件でも「動きなし」とは言えない。
  const unknown = moves?.zero_unknown ?? false;
  const count = (n: number) => unknown && n === 0 ? '分からない' : n;
  const waiting = data.status === 'failed' || (data.status === 'ready' && data.refresh_failed) ? '取得できませんでした' : '集計中';
  const counts = (key: MoveKey): number | string => !moves ? waiting : key !== 'moves_zero' ? count(movesOf(moves, key).length) : moves.zero_deals ? count(moves.zero_deals.length) : '集計中';
  const line = (label: string, group: MoveKey[]) => <CountLine label={label} items={group.map(key => ({ key, label: titles[key], count: counts(key) }))} openKey={openKey} onToggle={key => { onToggle(openKey === key ? null : key as MoveKey); }} />;
  const open = keys.find(key => key === openKey);
  return <div className="jh-moves">
    {line('掲載の確認（直近7日）', checkKeys)}
    {moves && !open && <ShortList moves={moves} onOpenDeal={onOpenDeal} onOpenListing={onOpenListing} />}
    {line('そのほかの掲載の動き', otherKeys)}
    {moves && <ul className="jh-sources" aria-label="媒体ごとの確認した日">{moves.sources.map(source => <li key={source.media} className={sure(source) ? '' : 'jh-source-unknown'}>
      {!sure(source) && <span aria-hidden="true">？ </span>}<strong>{mediaNames[source.media]}</strong> {sourceText(source)}{goneText(source)}
      {(source.state === 'ok' || source.state === 'partial') && source.unseen > 0 && `・掲載中 ${String(source.live ?? 0)}件のうち ${String(source.unseen)}件は${String(moves.unseen_days)}日以上、媒体の一覧で見ていません`}
    </li>)}</ul>}
    {open && <MovesList key={open} data={data} open={open} moves={moves} waiting={waiting} unknown={unknown} onClose={() => { onToggle(null); }} onOpenDeal={onOpenDeal} onOpenListing={onOpenListing} />}
  </div>;
}

const movesOf = (moves: ListingMoves, key: Exclude<MoveKey, 'moves_zero'>): ListingMove[] =>
  key === 'moves_ended' ? moves.ended.filter(row => !row.replaced) : key === 'moves_swapped' ? moves.ended.filter(row => row.replaced) : key === 'moves_published' ? moves.published : moves.returned;

/** 確かめるものが少ないときは、その場に出す（担当 1 人なら、ほとんどの人がここだけで足りる）。 */
function ShortList({ moves, onOpenDeal, onOpenListing }: { moves: ListingMoves; onOpenDeal: (deal: ChangedDeal) => void; onOpenListing: (id: string) => void }) {
  if (!moves.zero_deals) return null;
  const zero = new Set(moves.zero_deals.map(row => row.deal.id));
  // 0件になった案件の求人は、案件の行だけにまとめる。
  const ended = movesOf(moves, 'moves_ended').filter(row => !row.deals.every(deal => zero.has(deal.id)));
  const total = zero.size + ended.length;
  if (total === 0 || total > SHORT_LIST) return null;
  return <ul className="jh-check" aria-label="確かめる案件と求人">
    {moves.zero_deals.map(row => <li key={row.deal.id}><strong className="jh-check-kind">掲載中 0件</strong><span>{row.deal.company ?? '—'}</span><DealButton deal={row.deal} onOpenDeal={onOpenDeal} /><span className="jh-check-note">{formatDateJst(row.at).slice(5)} に終了{row.end_state === 'confirmed' ? '' : `（${endLabels[row.end_state]}）`}{elsewhere(row) && `・${elsewhere(row)}`}</span></li>)}
    {ended.map(row => <li key={row.id}><span className="jh-check-kind">掲載終了</span><span>{row.deals[0]?.company ?? '—'}</span><button type="button" className="jc-go" onClick={() => { onOpenListing(row.id); }}>{row.title ?? '求人名なし'}</button><span className="jh-check-note">{row.place ? `${row.place}・` : ''}{row.media ? mediaNames[row.media] : '—'}・{formatDateJst(row.at).slice(5)} に終了{row.end_state && row.end_state !== 'confirmed' ? `（${endLabels[row.end_state]}）` : ''}</span></li>)}
  </ul>;
}
const elsewhere = (row: ListingZeroDeal) => [
  row.other_deals_live > 0 ? `同じ会社のほかの案件で掲載中 ${String(row.other_deals_live)}件` : '',
  row.elsewhere.length ? `${row.elsewhere.map(media => mediaNames[media]).join('・')}に同じ会社名の掲載あり` : '',
].filter(Boolean).join('・');

const sure = (source: ListingSource) => source.state === 'ok' || source.state === 'checking';

function MovesList({ data, open, moves, waiting, unknown, onClose, onOpenDeal, onOpenListing }: { data: RecentChangesResponse; open: MoveKey; moves: ListingMoves | null | undefined; waiting: string; unknown: boolean; onClose: () => void; onOpenDeal: (deal: ChangedDeal) => void; onOpenListing: (id: string) => void }) {
  const reveal = useRevealOnMount();
  const title = titles[open];
  // 契約中の案件かがまだ分からない間は、0件の案件を出さない。
  const loading = !moves || (open === 'moves_zero' && moves.zero_deals === null);
  const rows = !moves || open === 'moves_zero' ? [] : movesOf(moves, open);
  const total = open === 'moves_zero' ? moves?.zero_deals?.length ?? 0 : rows.length;
  const notes: Record<MoveKey, string> = {
    moves_published: '初めて取り込んだときに掲載中だった求人と、非公開で作っておいて初めて掲載した求人も含みます。',
    moves_ended: '載せ替えも、同じ市区町村・近い職種の求人への入れ替えも見当たらない求人です。意図して止めたものか、確かめてください。「確認待ち」は、媒体の一覧から消えただけでまだ戻ることがあるか、載せ替えた求人がまだ一覧に出ていないことがある求人です。',
    moves_swapped: '載せ替え＝同じ求人名・同じ場所の求人が、別の番号で掲載中。入れ替え＝前後48時間以内に、同じ案件・同じ媒体で、同じ市区町村・近い職種の別の求人を掲載。',
    moves_returned: '掲載中でなくなったと記録してから、14日以内に掲載中へ戻った求人です。続けて掲載していたのか、いったん止めて載せ直したのかは区別できません。',
    moves_zero: `契約中の案件のうち、${countedMedia}の掲載中の求人が、直近7日にすべて終わった案件です。番号を変えて載せ替えた案件は入れていません。アイデム・ブルルなど、ほかの媒体の求人は案件に結び付いていないため数えていません。同じ会社名の掲載が見つかったときだけ「ほかの掲載」に出します。HRハッカーと AirWork の両方の番号を持つ求人も数えていないため、その求人が掲載中でも、ここに出ることがあります。載せ替えと見分けるため、終わってからここに出るまで最大6時間ほどかかります。`,
  };
  return <section ref={reveal} className="jh-list" aria-label={`${title}の一覧`}>
    <div className="jh-list-head"><h3>{title}{!loading && !(unknown && total === 0) ? `（${String(total)}件）` : ''}</h3><CloseListButton label={`${title}の一覧`} onClick={onClose} /></div>
    <p className="jh-note">{notes[open]}{unknown && total > 0 ? '取得が止まっている所の、止まった後の変化は入っていません。' : ''}</p>
    {data.status === 'ready' && <ReportFreshness builtAt={data.built_at} stale={data.stale} refreshing={data.refreshing} />}
    {loading ? <p role="status">{moves ? '集計中' : waiting}</p>
      : total === 0 ? <p>{unknown ? '取得が止まっている所があるため、分かりません。' : open === 'moves_zero' ? '該当する案件はありません。' : '該当する求人はありません。'}</p>
        : open === 'moves_zero' ? <Table heads={['記録した日時', '会社', '案件名', '終わった求人', '終了の確かさ', 'ほかの掲載']}>
          {moves.zero_deals?.map(row => <tr key={row.deal.id}><td className="jh-nowrap">{formatDateTimeJst(row.at, '—')}</td><td>{row.deal.company ?? '—'}</td><th scope="row"><DealButton deal={row.deal} onOpenDeal={onOpenDeal} /></th><td>{row.ended}件</td><td><EndChip state={row.end_state} /></td><td>{elsewhere(row) || '分からない'}</td></tr>)}
        </Table>
          : <Table heads={['記録した日時', '会社', '案件名', '求人名', '媒体', open === 'moves_ended' ? '終了の確かさ' : open === 'moves_swapped' ? '代わりの求人' : '状態', 'これまでの動き']}>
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
    <th scope="row"><button type="button" className="jc-go" onClick={() => { onOpenListing(row.id); }}>{row.title ?? '求人名なし'}</button>{row.place && <div className="jh-check-note">{row.place}</div>}</th>
    <td className="jh-nowrap">{row.media ? mediaNames[row.media] : '—'}</td>
    <td className="jh-nowrap">{open === 'moves_swapped' ? row.replaced === 'same' ? '載せ替え' : '入れ替え' : row.end_state ? <EndChip state={row.end_state} /> : open === 'moves_returned' ? '再び掲載中' : row.first_seen ? '初めて取り込み' : '掲載開始'}</td>
    <td><ol className="jh-steps">{row.steps.map(step => <li key={step.at + step.label}>{formatDateTimeJst(step.at, '—').slice(5)} {step.label}</li>)}</ol></td>
  </tr>;
}
