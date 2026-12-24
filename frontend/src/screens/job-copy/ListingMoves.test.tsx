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
const none = { live: null, unseen: 0, accounts: null, stopped: 0, stopped_last_seen: null, stopped_companies: [], pages_gone: 0 };
const moves: ListingMoves = {
  confirm_hours: 48, unseen_days: 7, published: [], zero_unknown: false,
  returned: [{ id: '2', title: '合成求人B', place: null, media: 'airwork', deals: [deal], at: '2026-10-19T00:00:00Z', end_state: null, replaced: null, first_seen: false, steps: [] }],
  ended: [{ id: '1', title: '合成求人', place: '東京都港区', media: 'hrh', deals: [deal], at: '2026-10-19T00:00:00Z', end_state: 'pending', replaced: null, first_seen: false, steps: [{ at: '2026-09-01T00:00:00Z', label: '掲載中' }, { at: '2026-10-19T00:00:00Z', label: '掲載終了' }] }],
  zero_deals: [{ deal, at: '2026-10-19T00:00:00Z', end_state: 'pending', ended: 1, elsewhere: ['bruru'], other_deals_live: 3 }, { deal: { ...deal, id: '11', name: '合成案件B' }, at: '2026-10-18T00:00:00Z', end_state: 'confirmed', ended: 2, elsewhere: [], other_deals_live: 0 }],
  sources: [{ ...none, media: 'hrh', state: 'ok', last_seen: '2026-10-20', live: 12, unseen: 2 }, { ...none, media: 'airwork', state: 'ok', last_seen: '2026-10-19', live: 3, accounts: 2 }],
};
const source = (value: Partial<ListingSource> & Pick<ListingSource, 'media' | 'state'>): ListingSource => ({ ...none, last_seen: null, ...value });
const response = (value?: ListingMoves | null): RecentChangesResponse => ({ status: 'ready', refresh_failed: false, report: { count: 0, listings: [] }, ...(value === undefined ? {} : { moves: value }) });
const openDeal = vi.fn();
function Harness({ data, tester = true }: { data: RecentChangesResponse; tester?: boolean }) {
  const [open, setOpen] = useState<string | null>(null);
  return <ConsultingTesterContext.Provider value={tester}><ListingMovesBlock data={data} openKey={open} onToggle={setOpen} onOpenDeal={openDeal} onOpenListing={vi.fn()} /><ul><ListingMovesRule moves={null} /></ul></ConsultingTesterContext.Provider>;
}
const chips = () => ['掲載の確認（直近7日）', 'そのほかの掲載の動き'].flatMap(name => within(screen.getByRole('group', { name })).getAllByRole('button').map(b => b.textContent));
const sources = () => within(screen.getByRole('list', { name: '媒体ごとの確認した日' })).getAllByRole('listitem').map(li => li.textContent);

it('件数から一覧を開き、いつ終わったか・確認待ちか・動きの経過を出す', () => {
  render(<Harness data={response(moves)} />);
  expect(chips()).toEqual(['数えている媒体で掲載中が0件になった案件 2件', '掲載が終わった（代わりの求人なし） 1件', '載せ替え・入れ替え 0件', '新しく掲載 0件', '掲載中に戻った 1件']);
  expect(sources()).toEqual(['HRハッカー 10/20 に確認・掲載中 12件のうち 2件は7日以上、媒体の一覧で見ていません', 'AirWork 10/19 に確認']);
  fireEvent.click(screen.getByRole('button', { name: /掲載が終わった/ }));
  expect(within(screen.getByRole('region', { name: '掲載が終わった（代わりの求人なし）の一覧' })).getAllByRole('row')[1]?.textContent).toBe('2026/10/19 09:00合成運輸合成案件A合成求人東京都港区HRハッカー… 確認待ち09/01 09:00 掲載中10/19 09:00 掲載終了');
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
  expect(within(list).getAllByRole('row').slice(1).map(row => row.lastElementChild?.textContent)).toEqual(['同じ会社のほかの案件で掲載中 3件・ブルルに同じ会社名の掲載あり', '分からない']);
});
it('取得が止まったアカウント・読めないシート・確認中を区別して出す', () => {
  render(<Harness data={response({ ...moves, sources: [
    source({ media: 'hrh', state: 'stopped', last_seen: '2026-10-10' }),
    source({ media: 'airwork', state: 'partial', last_seen: '2026-10-19', live: 3, accounts: 5, stopped: 2, stopped_last_seen: '2026-10-08', stopped_companies: ['合成運輸', '合成倉庫'] }),
    source({ media: 'reclogi', state: 'ok', last_seen: '2026-10-20', live: 4, pages_gone: 1 }),
    source({ media: 'jobgear', state: 'unread' }), source({ media: 'bruru', state: 'not_tracked', last_seen: '2026-10-20', stopped: 3 })] })} />);
  expect(sources()).toEqual([
    '？ HRハッカー 10/10 を最後に取得できていません。掲載の変化は媒体の管理画面で確かめてください',
    '？ AirWork 10/19 に確認。5アカウントのうち2つは取得できていません（いちばん長い所は 10/08 が最後）：合成運輸、合成倉庫',
    'リクロジ 10/20 に確認・1件は求人ページがもうありません（記録は掲載中のまま。掲載中の数には入れていません）',
    '？ アイデム 確かめられませんでした。掲載の変化は媒体の管理画面で確かめてください',
    '？ ブルル 10/20 に確認。前の日との比較はしていません。3社は取得できていません']);
});
it('止まっている所があれば 0 件とは言わない。揃うまでは集計中', () => {
  const empty = { ...moves, ended: [], returned: [], zero_deals: [] };
  const view = render(<Harness data={response({ ...empty, zero_unknown: true })} />);
  expect(chips().every(text => text.endsWith('分からない'))).toBe(true);
  // 契約中の案件かがまだ分からない間は、0件の案件だけ集計中。
  view.rerender(<Harness data={response({ ...empty, zero_deals: null })} />);
  expect(chips().map(text => text.split(' ')[1])).toEqual(['集計中', '0件', '0件', '0件', '0件']);
  view.rerender(<Harness data={response(null)} />);
  expect(chips().every(text => text.endsWith('集計中'))).toBe(true);
  view.rerender(<Harness data={response()} />);
  expect(screen.queryByRole('button')).toBeNull();
  expect(movesPending({ ...moves, zero_deals: null })).toBe(true);
  expect(movesPending({ ...moves, sources: [source({ media: 'bruru', state: 'checking' })] })).toBe(true);
  expect([moves, null, undefined].some(movesPending)).toBe(false);
});
it('確かめるものが少なければ、押さなくても出す。載せ替えと0件の案件の求人は重ねない', () => {
  const other = { ...deal, id: '20' };
  const [end] = moves.ended;
  if (!end) throw new Error('fixture');
  const rows = [end, { ...end, id: '3', title: '合成求人C', deals: [other] }, { ...end, id: '4', title: '合成求人D', deals: [other], replaced: 'same' as const }];
  const view = render(<Harness data={response({ ...moves, ended: rows })} />);
  const list = screen.getByRole('list', { name: '確かめる案件と求人' });
  expect(within(list).getAllByRole('listitem').map(li => li.textContent)).toEqual([
    '掲載中 0件合成運輸合成案件A10/19 に終了（確認待ち）・同じ会社のほかの案件で掲載中 3件・ブルルに同じ会社名の掲載あり',
    '掲載中 0件合成運輸合成案件B10/18 に終了',
    '掲載終了合成運輸合成求人C東京都港区・HRハッカー・10/19 に終了（確認待ち）']);
  fireEvent.click(screen.getByRole('button', { name: /載せ替え・入れ替え/ }));
  expect(within(screen.getByRole('region', { name: '載せ替え・入れ替えの一覧' })).getByText('載せ替え')).toBeTruthy();
  expect(screen.queryByRole('list', { name: '確かめる案件と求人' })).toBeNull();
  // 多いときは件数だけ。
  view.unmount();
  render(<Harness data={response({ ...moves, ended: Array.from({ length: 11 }, (_, i) => ({ ...end, id: String(i), deals: [other] })) })} />);
  expect(screen.queryByRole('list', { name: '確かめる案件と求人' })).toBeNull();
});
it('テスターでない人には、欄も数え方も出さない', () => {
  render(<Harness tester={false} data={response(moves)} />);
  expect(screen.queryByRole('button')).toBeNull();
  expect(document.body.textContent).toBe('');
});
