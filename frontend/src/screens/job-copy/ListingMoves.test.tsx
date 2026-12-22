// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, expect, it, vi } from 'vitest';
import type { ListingMoves } from '../../generated/ListingMoves';
import type { ListingSource } from '../../generated/ListingSource';
import { ConsultingTesterContext } from '../../shell/consultingTester';
import { ListingMovesBlock, ListingMovesRule, movesPending } from './ListingMoves';
import type { RecentChangesResponse } from './RecentChangesCard';

afterEach(cleanup);
const deal = { id: '10', name: '合成案件A', company: '合成運輸' };
const none = { live: null, unseen: 0, accounts: null, stopped: 0, stopped_last_seen: null };
const moves: ListingMoves = {
  confirm_hours: 48, unseen_days: 7, published: [], zero_unknown: false,
  returned: [{ id: '2', title: '合成求人B', media: 'airwork', deals: [deal], at: '2026-10-19T00:00:00Z', end_state: null, first_seen: false, steps: [] }],
  ended: [{ id: '1', title: '合成求人', media: 'hrh', deals: [deal], at: '2026-10-19T00:00:00Z', end_state: 'pending', first_seen: false, steps: [{ at: '2026-09-01T00:00:00Z', label: '掲載中' }, { at: '2026-10-19T00:00:00Z', label: '掲載終了' }] }],
  zero_deals: [{ deal, at: '2026-10-19T00:00:00Z', end_state: 'pending', ended: 1, elsewhere: ['bruru'] }, { deal: { ...deal, id: '11', name: '合成案件B' }, at: '2026-10-18T00:00:00Z', end_state: 'confirmed', ended: 2, elsewhere: [] }],
  sources: [{ ...none, media: 'hrh', state: 'ok', last_seen: '2026-10-20', live: 12, unseen: 2 }, { ...none, media: 'airwork', state: 'ok', last_seen: '2026-10-19', live: 3, accounts: 2 }],
};
const source = (value: Partial<ListingSource> & Pick<ListingSource, 'media' | 'state'>): ListingSource => ({ ...none, last_seen: null, ...value });
const response = (value?: ListingMoves | null): RecentChangesResponse => ({ status: 'ready', refresh_failed: false, report: { count: 0, listings: [] }, ...(value === undefined ? {} : { moves: value }) });
const openDeal = vi.fn();
function Harness({ data, tester = true }: { data: RecentChangesResponse; tester?: boolean }) {
  const [open, setOpen] = useState<string | null>(null);
  return <ConsultingTesterContext.Provider value={tester}><ListingMovesBlock data={data} openKey={open} onToggle={setOpen} onOpenDeal={openDeal} onOpenListing={vi.fn()} /><ul><ListingMovesRule moves={null} /></ul></ConsultingTesterContext.Provider>;
}
const chips = () => within(screen.getByRole('group', { name: '掲載の動き（直近7日）' })).getAllByRole('button').map(b => b.textContent);
const sources = () => within(screen.getByRole('list', { name: '媒体ごとの最後に見た日' })).getAllByRole('listitem').map(li => li.textContent);

it('件数から一覧を開き、いつ終わったか・確認待ちか・動きの経過を出す', () => {
  render(<Harness data={response(moves)} />);
  expect(chips()).toEqual(['新しく掲載 0件', '掲載が終わった 1件', '掲載中に戻った 1件', '数えている媒体で掲載中が0件になった案件 2件']);
  expect(sources()).toEqual(['HRハッカー 最後に見た日 10/20・掲載中 12件のうち 2件は7日以上、媒体の一覧で見ていません', 'AirWork 最後に見た日 10/19']);
  fireEvent.click(screen.getByRole('button', { name: /掲載が終わった/ }));
  expect(within(screen.getByRole('region', { name: '掲載が終わったの一覧' })).getAllByRole('row')[1]?.textContent).toBe('2026/10/19 09:00合成運輸合成案件A合成求人HRハッカー… 確認待ち09/01 09:00 掲載中10/19 09:00 掲載終了');
  fireEvent.click(screen.getByRole('button', { name: '合成案件A' }));
  expect(openDeal).toHaveBeenCalledWith(deal);
  fireEvent.click(screen.getByRole('button', { name: /掲載中に戻った/ }));
  const returned = screen.getByRole('region', { name: '掲載中に戻ったの一覧' }).textContent;
  expect(returned).toContain('再び掲載中');
  expect(returned).not.toContain('取り消し');
  // 掲載前に戻しただけの求人も入るので、「終了と記録した」とは言わない。
  expect(returned).toContain('掲載中でなくなったと記録してから、14日以内に');
});
it('0件になった案件には数えている媒体を書き、ほかの媒体の掲載か「分からない」を添える', () => {
  render(<Harness data={response(moves)} />);
  fireEvent.click(screen.getByRole('button', { name: /0件になった案件/ }));
  const list = screen.getByRole('region', { name: '数えている媒体で掲載中が0件になった案件の一覧' });
  expect(list.textContent).toContain('HRハッカー・AirWork・リクロジの掲載中の求人が');
  expect(list.textContent).toContain('HRハッカーと AirWork の両方の番号を持つ求人も数えていない');
  expect(within(list).getAllByRole('row').slice(1).map(row => row.lastElementChild?.textContent)).toEqual(['ブルルに同じ会社名の掲載あり', '分からない']);
});
it('取得が止まったアカウント・読めないシート・確認中を区別して出す', () => {
  render(<Harness data={response({ ...moves, sources: [
    source({ media: 'hrh', state: 'stopped', last_seen: '2026-10-10' }),
    source({ media: 'airwork', state: 'partial', last_seen: '2026-10-19', live: 3, accounts: 5, stopped: 2, stopped_last_seen: '2026-10-08' }),
    source({ media: 'jobgear', state: 'unread' }), source({ media: 'bruru', state: 'not_tracked', last_seen: '2026-10-20', stopped: 3 })] })} />);
  expect(sources()).toEqual([
    '？ HRハッカー 分からない（取得が止まっています。最後に見た日 10/10）',
    '？ AirWork 5アカウントのうち2アカウントは分からない（取得が止まっています。いちばん古い所で最後に見た日 10/08）。ほかは最後に見た日 10/19',
    '？ アイデム 分からない（取得の結果を読めませんでした）',
    '？ ブルル 変化は分からない（最後に見た日 10/20。前の日との比較はしていません）・3社は取得できていません']);
});
it('止まっている所があれば 0 件とは言わない。揃うまでは集計中', () => {
  const empty = { ...moves, ended: [], returned: [], zero_deals: [] };
  const view = render(<Harness data={response({ ...empty, zero_unknown: true })} />);
  expect(chips().every(text => text.endsWith('分からない'))).toBe(true);
  // 契約中の案件かがまだ分からない間は、0件の案件だけ集計中。
  view.rerender(<Harness data={response({ ...empty, zero_deals: null })} />);
  expect(chips().map(text => text.split(' ')[1])).toEqual(['0件', '0件', '0件', '集計中']);
  view.rerender(<Harness data={response(null)} />);
  expect(chips().every(text => text.endsWith('集計中'))).toBe(true);
  view.rerender(<Harness data={response()} />);
  expect(screen.queryByRole('button')).toBeNull();
  expect(movesPending({ ...moves, zero_deals: null })).toBe(true);
  expect(movesPending({ ...moves, sources: [source({ media: 'bruru', state: 'checking' })] })).toBe(true);
  expect([moves, null, undefined].some(movesPending)).toBe(false);
});
it('テスターでない人には、欄も数え方も出さない', () => {
  render(<Harness tester={false} data={response(moves)} />);
  expect(screen.queryByRole('button')).toBeNull();
  expect(document.body.textContent).toBe('');
});
