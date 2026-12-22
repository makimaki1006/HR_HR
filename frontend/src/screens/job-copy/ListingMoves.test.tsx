// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, expect, it, vi } from 'vitest';
import type { ListingMoves } from '../../generated/ListingMoves';
import { ListingMovesBlock } from './ListingMoves';
import type { RecentChangesResponse } from './RecentChangesCard';

afterEach(cleanup);
const deal = { id: '10', name: '合成案件A', company: '合成運輸' };
const moves: ListingMoves = {
  confirm_hours: 48, unseen_days: 7, published: [], returned: [],
  ended: [{ id: '1', title: '合成求人', media: 'hrh', deals: [deal], at: '2026-10-19T00:00:00Z', end_state: 'pending', first_seen: false, steps: [{ at: '2026-09-01T00:00:00Z', label: '掲載中' }, { at: '2026-10-19T00:00:00Z', label: '掲載終了' }] }],
  zero_deals: [{ deal, at: '2026-10-19T00:00:00Z', end_state: 'pending', ended: 1 }],
  sources: [{ media: 'hrh', state: 'ok', last_seen: '2026-10-20', live: 12, unseen: 2 }, { media: 'airwork', state: 'ok', last_seen: '2026-10-19', live: 3, unseen: 0 }, { media: 'jobgear', state: 'stopped', last_seen: null, live: null, unseen: 0 }],
};
const response = (value?: ListingMoves | null): RecentChangesResponse => ({ status: 'ready', refresh_failed: false, report: { count: 0, listings: [] }, ...(value === undefined ? {} : { moves: value }) });
const openDeal = vi.fn();
function Harness({ data }: { data: RecentChangesResponse }) {
  const [open, setOpen] = useState<string | null>(null);
  return <ListingMovesBlock data={data} openKey={open} onToggle={setOpen} onOpenDeal={openDeal} onOpenListing={vi.fn()} />;
}

it('件数から一覧を開き、いつ終わったか・確認待ちか・動きの経過を出す。止まった媒体は「分からない」', () => {
  render(<Harness data={response(moves)} />);
  expect(screen.getAllByRole('button').map(b => b.textContent)).toEqual(['新しく掲載 0件', '掲載が終わった 1件', '掲載中に戻った 0件', '掲載中が0件になった案件 1件']);
  expect(screen.getAllByRole('listitem').map(li => li.textContent)).toEqual([
    'HRハッカー 最後に見た日 10/20・掲載中 12件のうち 2件は7日以上、媒体の一覧で見ていません', 'AirWork 最後に見た日 10/19',
    '？ アイデム 分からない（取得が止まっています。見た記録なし）']);
  fireEvent.click(screen.getByRole('button', { name: /掲載が終わった/ }));
  expect(within(screen.getByRole('region', { name: '掲載が終わったの一覧' })).getAllByRole('row')[1]?.textContent).toBe('2026/10/19 09:00合成運輸合成案件A合成求人HRハッカー… 確認待ち09/01 09:00 掲載中10/19 09:00 掲載終了');
  fireEvent.click(screen.getByRole('button', { name: '合成案件A' }));
  expect(openDeal).toHaveBeenCalledWith(deal);
});
it('主な媒体の取得が両方止まっていれば 0 件とは言わない。履歴が揃うまでは集計中', () => {
  const stopped = { ...moves, ended: [], zero_deals: [], sources: moves.sources.map(s => ({ ...s, state: 'stopped' as const })) };
  const view = render(<Harness data={response(stopped)} />);
  expect(screen.getAllByRole('button').every(b => b.textContent.endsWith('分からない'))).toBe(true);
  // 片方だけでも、その媒体に掲載中の求人があれば同じ。
  view.rerender(<Harness data={response({ ...stopped, sources: moves.sources.map(s => s.media === 'airwork' ? { ...s, state: 'stopped' as const } : s) })} />);
  expect(screen.getByRole('button', { name: '新しく掲載 分からない' })).toBeTruthy();
  view.rerender(<Harness data={response(null)} />);
  expect(screen.getAllByRole('button').every(b => b.textContent.endsWith('集計中'))).toBe(true);
  view.rerender(<Harness data={response()} />);
  expect(screen.queryByRole('button')).toBeNull();
});
