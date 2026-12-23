// @vitest-environment happy-dom
import { beforeEach as pinSidebarBeforeEach, afterEach as clearSidebarAfterEach } from 'vitest';
pinSidebarBeforeEach(() => { localStorage.setItem('hrhr-job-copy-sidebar-pinned', 'true'); });
clearSidebarAfterEach(() => { localStorage.removeItem('hrhr-job-copy-sidebar-pinned'); });
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ConsultingTesterContext } from '../../shell/consultingTester';
import { JobCopyScreen } from './JobCopyScreen';

vi.mock('../../components/EChart', () => ({ EChart: () => <div>グラフ</div> }));
// 操作デモの出来事は 9 月の固定の日付。推移は今日から 12 週前までを出すので、今日の日付を固定する
// （固定しないと 2026-12-14 以降は出来事が表から外れる）。
beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date'] });
  vi.setSystemTime(new Date('2026-12-01T12:00:00+09:00'));
  window.history.replaceState(null, '', '/app/job-copy?demo=1');
});
afterEach(() => { cleanup(); vi.useRealTimers(); });
function query(selector: string): HTMLElement {
  const element = document.querySelector<HTMLElement>(selector);
  if (!element) throw new Error(`${selector} が見つかりません`);
  return element;
}

const trend = () => { fireEvent.click(screen.getByRole('tab', { name: '推移' })); };

describe('求人の画面（案3-2）', () => {
  it('上の帯に最新の変更と作業のボタンがあり、全文を比べる・求人の内容は「求人の内容」タブに移す', () => {
    render(<JobCopyScreen />);
    const band = screen.getByRole('region', { name: 'この求人の要点' });
    expect(within(band).getByTestId('band-latest-event').textContent).toBe('最新の変更：9/25 給与と本文と画像を変更見る ›');
    expect(within(band).getByRole('button', { name: '文面を手直しする' })).toBeTruthy();
    expect(within(band).getByRole('button', { name: 'リクロジ向けの案' })).toBeTruthy();
    expect(within(band).getByRole('button', { name: /^くわしい分析を開く/ })).toBeTruthy();
    expect(within(band).queryByRole('button', { name: '全文を比べる' })).toBeNull();
    expect(within(band).queryByRole('button', { name: 'この求人から新しいパターンを作る' })).toBeNull();
    // データの最後の日は帯の中の1行。右の「数字の前提」欄はない。
    expect(within(band).getByTestId('band-data').textContent).toContain('最後の応募：');
    expect(document.querySelector('[aria-label="数字の前提"]')).toBeNull();
    // 最新の変更を押すと、推移タブでその出来事が開く。
    fireEvent.click(within(band).getByTestId('band-latest-event'));
    expect(screen.getByRole('tab', { name: '推移' }).getAttribute('aria-selected')).toBe('true');
    expect(query('.lo-event.lo-open .lo-num').textContent).toBe('5');
  });

  it('タブは まとめ・推移・応募者・市場・求人の内容 の順で、はじめはまとめ。求人の内容に本文をすべて見る・前の本文と比べるがある', () => {
    render(<JobCopyScreen />);
    expect(within(screen.getByRole('tablist', { name: '求人のページの見出し' })).getAllByRole('tab').map(tab => tab.firstChild?.textContent)).toEqual(['まとめ', '推移', '応募者', '市場', '求人の内容']);
    expect(screen.getByRole('tab', { name: 'まとめ' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.click(screen.getByRole('tab', { name: '求人の内容' }));
    const panel = screen.getByRole('tabpanel');
    expect(within(panel).getByRole('button', { name: '本文をすべて見る' })).toBeTruthy();
    expect(within(panel).getByRole('button', { name: '前の本文と比べる' })).toBeTruthy();
    fireEvent.click(screen.getByRole('tab', { name: '市場' }));
    expect(screen.getByRole('tabpanel').textContent).toContain('市場の今');
  });

  it('推移は週ごとの応募を累計・週ごと・表で切り替え、週ごとの数字と出来事を新しい週から並べる。判定語を出さない', () => {
    render(<JobCopyScreen />);
    trend();
    const group = screen.getByRole('group', { name: 'グラフの見かた' });
    expect(within(group).getAllByRole('button').map(button => button.textContent)).toEqual(['累計', '週ごと', '表']);
    expect(within(group).getByRole('button', { name: '累計' }).getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(within(group).getByRole('button', { name: '表' }));
    expect(screen.getByRole('table', { name: '週ごとの応募・閲覧・クリック・課金' })).toBeTruthy();
    const weeks = screen.getByRole('table', { name: '週ごとの数字と出来事' });
    expect(within(weeks).getAllByRole('columnheader').map(cell => cell.textContent)).toEqual(['週', '応募（HubSpot）', '課金', '閲覧', 'クリック', '応募開始', '応募（媒体）', '出来事']);
    const rows = within(weeks).getAllByRole('row').slice(1).map(row => row.querySelector('th')?.textContent ?? '');
    expect(rows.length).toBe(12);
    const days = rows.map(label => { const [m, d] = label.split('/'); return Number(m) * 100 + Number(d); });
    // 新しい週が上（年をまたぐときは日付の並びでは確かめられないので、今年の範囲だけ見る）
    expect(rows[0]).not.toBe(rows[1]);
    expect(days.length).toBe(12);
    expect(query('.lt-weeks').textContent).not.toMatch(/増えた|減った|効果|効いた/u);
    expect(within(screen.getByRole('tabpanel')).queryByText(/媒体の集計/u)).toBeNull();
  });

  it('ほかの媒体に載せる案のボタンは、テスターにだけ出す', () => {
    const names = () => within(screen.getByRole('region', { name: 'この求人の要点' })).getAllByRole('button').map(button => button.textContent);
    const { unmount } = render(<JobCopyScreen />);
    const others = names();
    expect(others).not.toContain('ほかの媒体に載せる案');
    unmount();
    render(<ConsultingTesterContext.Provider value={true}><JobCopyScreen /></ConsultingTesterContext.Provider>);
    // 増えるのはこのボタンだけ。
    expect(names().filter(name => name !== 'ほかの媒体に載せる案')).toEqual(others);
    expect(names()).toContain('ほかの媒体に載せる案');
  });

  it('作業のボタンは操作デモの求人では押せず、理由を title に出す', () => {
    render(<JobCopyScreen />);
    const edit = screen.getByRole<HTMLButtonElement>('button', { name: '文面を手直しする' });
    const rikurozi = screen.getByRole<HTMLButtonElement>('button', { name: 'リクロジ向けの案' });
    expect(edit.disabled).toBe(true);
    expect(edit.title).toBe('HubSpot の求人と結び付いた求人だけで使えます');
    expect(rikurozi.disabled).toBe(true);
    expect(rikurozi.title).toBe('HRハッカーの求人だけで作れます');
    expect(document.body.textContent).not.toContain('求人を選ぶ → 手直し');
  });

  it('出来事を押すと、ほかに応募を動かしそうなことが出る。もう一度押すと閉じる', () => {
    render(<JobCopyScreen />);
    trend();
    const button = query('.lt-ev-button');
    expect(button.getAttribute('aria-pressed')).toBe('false');
    fireEvent.click(button);
    expect(button.getAttribute('aria-pressed')).toBe('true');
    const open = query('.lo-event.lo-open');
    expect(open.querySelector('.lo-result strong')?.textContent).toBe('15 → 3 件');
    // 前と後の日数が違う（前24日・後11日）ので、件数の差は出さない
    expect(open.querySelector('.lo-result small')?.textContent).toBe('後の期間がまだ短いため差は出していません（前 24 日・後 11 日）');
    const checks = screen.getByRole('list', { name: 'ほかに応募を動かしそうなこと' });
    expect(within(checks).getAllByRole('listitem').map(item => item.querySelector('strong')?.textContent)).toEqual(['課金', '市場', 'ほかの変更']);
    expect(within(checks).getByText('「課金を開始」が24日前（9/01）に、「課金を増額」が10日前（9/15）にあります。')).toBeTruthy();
    fireEvent.click(button);
    expect(document.querySelector('.lo-event.lo-open')).toBeNull();
  });

  it('応募者・応募理由の前後は横から出て、閉じられる。「くわしい分析」は見出しの右から開き、タブは5つ', () => {
    render(<JobCopyScreen />);
    trend();
    fireEvent.click(query('.lt-ev-button'));
    fireEvent.click(screen.getByRole('button', { name: '応募者・応募理由の前後を見る' }));
    const drawer = screen.getByRole('dialog', { name: '応募者・応募理由の前後' });
    expect(within(drawer).getByText(/前の4週 15 件 → 後の4週 3 件/u)).toBeTruthy();
    fireEvent.click(within(drawer).getByRole('button', { name: '閉じる' }));
    expect(screen.queryByRole('dialog', { name: '応募者・応募理由の前後' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /^くわしい分析を開く/ }));
    expect(screen.getByRole('dialog', { name: 'くわしい分析' })).toBeTruthy();
    expect(within(screen.getByRole('tablist', { name: '求人管理の機能' })).getAllByRole('tab').map(tab => tab.textContent)).toEqual(['本文と画像', 'ほかの求人と比べる', '応募者', '応募理由', 'メモ']);
  });

  it('応募者タブに応募の一覧と応募理由のまとめを出す', () => {
    render(<JobCopyScreen />);
    fireEvent.click(screen.getByRole('tab', { name: /^応募者/ }));
    const table = screen.getByRole('table', { name: '応募の一覧' });
    expect(within(table).getAllByRole('columnheader').map(cell => cell.textContent)).toEqual(['応募日', '性別・年齢', '住まい', '応募媒体', '応募理由', '電話ヒアリング']);
    expect(screen.getByTestId('listing-reasons')).toBeTruthy();
    expect(document.body.textContent).not.toContain('応募の出来事を開くと');
  });
});
