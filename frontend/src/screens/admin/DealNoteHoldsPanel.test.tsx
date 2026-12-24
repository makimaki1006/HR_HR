// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DealNoteHold } from '../../generated/DealNoteHold';
import { DealNoteHoldsPanel } from './DealNoteHoldsPanel';

const HOLD: DealNoteHold = {
  uuid: 'u1', start_jst: '2026-12-11 14:00', host_email: 'a@example.com', topic: '商談', guests: '架空 太郎',
  reason: '決められない', held_at: '2026-12-11T05:40:00Z', pick: '', pick_dealname: '', picked_by: '', picked_at: '',
  applied_at: '', dry_at: '', result: '',
};
const PICKED = { pick: '9001', pick_dealname: '架空運輸_新規', picked_by: 'b@example.com', picked_at: '2026-12-14T01:00:00Z' };
const CAND = { deal_id: '9001', dealname: '架空運輸_新規', meeting_date: '2026/12/11', jikan: '', mail_persons: [], day_diff: 0 };

async function show(live: boolean, hold: Partial<DealNoteHold> = {}) {
  vi.stubGlobal('fetch', vi.fn((url: string) => Promise.resolve(new Response(JSON.stringify(
    url.includes('/candidates') ? { uuid: 'u1', cands: [CAND] } : { configured: true, live, portal_id: '1', rows: [{ ...HOLD, ...hold }] },
  ), { status: 200, headers: { 'content-type': 'application/json' } }))));
  render(<DealNoteHoldsPanel />);
  await screen.findByText('商談メモの保留');
}
const tab = (name: RegExp) => { fireEvent.click(screen.getByRole('tab', { name })); };
const text = () => document.body.textContent;

beforeEach(() => { window.history.replaceState(null, '', '/app/admin?view=deal-note-holds'); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

describe('商談メモの保留', () => {
  it('読むだけの間は、選んだ録画を済みにせず、まだ書いていないと出す', async () => {
    await show(false, { ...PICKED, dry_at: '2026-12-14T01:05:00Z', result: '読むだけ: メモを hrhr_dryrun に出した' });
    expect(screen.getByRole('tab', { name: /反映待ち 1/ })).toBeTruthy();
    expect(screen.getByTestId('holds-dryrun').textContent).toContain('いまは読むだけの設定なので、まだ書いていません');
    tab(/反映待ち/);
    expect(screen.getByTestId('hold-u1').textContent).toContain('いまは読むだけの設定なので、まだ書いていません');
    expect(screen.getByRole('button', { name: '選び直す' })).toBeTruthy();
  });

  it.each([
    [true, /取引に付けない/, '数分後に確定し、そのあとは選び直せません'],
    [false, /取引に付けない/, 'それまでは選び直せます'],
    [true, /この取引にする/, '数分後に、この取引の商談メモを作ります'],
    [false, /この取引にする/, 'HubSpot にはまだ書きません'],
  ])('決定の前に、選び直せるかと書く時期を出す (書き込み=%s %s)', async (live, button, want) => {
    await show(live);
    fireEvent.click(screen.getByRole('button', { name: '取引を選ぶ' }));
    fireEvent.click(await screen.findByRole('button', { name: button }));
    expect(screen.getByRole('status').textContent).toContain(want);
    if (!live) expect(screen.getByRole('status').textContent).not.toContain('数分後');
  });

  it('候補から外れて未選択に戻った録画は、理由を出して選び直せる', async () => {
    await show(true, { result: '前に選んだ「架空運輸_新規」は候補から外れていました。選び直してください。' });
    expect(screen.getByRole('tab', { name: /未選択 1/ })).toBeTruthy();
    expect(text()).toContain('候補から外れていました');
    expect(screen.getByRole('button', { name: '取引を選ぶ' })).toBeTruthy();
  });
});
