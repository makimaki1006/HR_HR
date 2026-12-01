// @vitest-environment happy-dom
// 配置の組み直し（2026-10-08）と、課金CSV → タイムラインの課金レーンのつながりを、画面全体で確かめる。
import { beforeEach as pinSidebarBeforeEach, afterEach as clearSidebarAfterEach } from 'vitest';
pinSidebarBeforeEach(() => { localStorage.setItem('hrhr-job-copy-sidebar-pinned', 'true'); });
clearSidebarAfterEach(() => { localStorage.removeItem('hrhr-job-copy-sidebar-pinned'); });
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { JobCopyScreen } from './JobCopyScreen';
import { openOtherAnalysis } from './openOtherAnalysis.test-helper';
import { toggleDataImport } from './moreMenu.testUtil';

vi.mock('../../components/EChart', () => ({ EChart: () => <div>グラフ</div> }));

beforeEach(() => { window.history.replaceState(null, '', '/app/job-copy?demo=1'); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

function upload(text: string) {
  const file = new File([new TextEncoder().encode(text)], 'billing.csv', { type: 'text/csv' });
  fireEvent.change(screen.getByLabelText('課金CSVファイル'), { target: { files: [file] } });
}
const lane = (name: string) => screen.getByRole('group', { name });
const periodTable = () => within(screen.getByRole('region', { name: '期間比較表の数値' })).getByRole('table');

describe('job copy layout', () => {
  it('opens on the weekly chart and event list with the list beside it, keeps the old tabs inside くわしい分析, and keeps imports and the applicant search out of the main flow', () => {
    const fetchSpy = vi.fn();
    vi.stubGlobal('fetch', fetchSpy);
    render(<JobCopyScreen />);
    // 初期表示は「週ごとの応募」と「出来事」。旧タブは主領域に出ない。
    expect(screen.getByRole('tab', { name: '求人の内容' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.click(screen.getByRole('tab', { name: '推移' }));
    expect(screen.getByRole('heading', { name: '週ごとの応募' })).toBeTruthy();
    expect(screen.getByRole('heading', { name: /^週ごとの数字と出来事/ })).toBeTruthy();
    expect(screen.queryByRole('tablist', { name: '求人管理の機能' })).toBeNull();
    expect(screen.queryByRole('dialog', { name: 'くわしい分析' })).toBeNull();
    // タイムラインはページのライフラインと重なるのでタブから外した。URL で開くと、見出しと戻る操作だけを出す。
    const drawer = openOtherAnalysis('タイムライン');
    const primary = within(drawer).getByRole('tablist', { name: '求人管理の機能' });
    expect(within(primary).getAllByRole('tab').map(tab => tab.textContent)).toEqual(['本文と画像', 'ほかの求人と比べる', '応募者', '応募理由', 'メモ']);
    expect(within(primary).queryByRole('tab', { name: 'タイムライン' })).toBeNull();
    expect(within(drawer).getAllByRole('heading', { name: 'タイムライン' }).length).toBeGreaterThan(0);
    expect(within(drawer).getByRole('region', { name: 'タイムライン' })).toBeTruthy();
    // 1 つしかないサブタブの段は出さない。旧来の操作バーも無い。
    expect(screen.queryByRole('tablist', { name: 'タイムラインの表示' })).toBeNull();
    expect(screen.queryByRole('tablist', { name: '本文・画像の表示' })).toBeNull();
    expect(screen.queryByRole('button', { name: '求人一覧に戻る' })).toBeNull();
    expect(screen.queryByRole('button', { name: '機能を切り替える' })).toBeNull();
    expect(document.querySelector('.jc-detail-actions')).toBeNull();
    // 一覧は 8 件。絞り込みは 1 行にたたむ。
    expect(document.querySelectorAll('.jc-job')).toHaveLength(8);
    expect(document.querySelector('.jc-filter-more')?.hasAttribute('open')).toBe(false);
    // データ取込は「⋯ その他」の中で閉じていて、HubSpot・媒体・課金CSV・外部文面の 4 つが中にある
    expect(screen.queryByRole('button', { name: 'データ取込' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'その他' }));
    expect(screen.getByRole('button', { name: 'データを取り込む（作業用）' }).getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(screen.getByRole('button', { name: 'その他' }));
    const importArea = document.getElementById('job-copy-data-import');
    expect(importArea?.hasAttribute('hidden')).toBe(true);
    expect(importArea?.querySelector('.jc-live-panel')).not.toBeNull();
    expect(importArea?.querySelector('.jc-media-import')).not.toBeNull();
    expect(importArea?.querySelector('.jc-billing')).not.toBeNull();
    expect(importArea?.querySelector('.jc-receive-entry')).not.toBeNull();
    // 応募者の条件検索はボタンを押すまで出さない
    expect(document.querySelector('.jc-reverse-search')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: '応募者の条件で探す' }));
    expect(screen.getByRole('region', { name: '応募者の条件から求人を探す' })).toBeTruthy();
    fireEvent.click(within(screen.getByRole('region', { name: '応募者の条件から求人を探す' })).getByRole('button', { name: '閉じる' }));
    expect(document.querySelector('.jc-reverse-search')).toBeNull();
    // データ出所の表示は 1 行の帯に残す
    expect(document.querySelector('.jc-topline .jc-demo')?.textContent).toContain('すべて架空');
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it('「⋯ その他」: データ取込を閉じると「その他」へフォーカスを戻し、固定一覧の切り替えにも押された状態を付けない', () => {
    vi.stubGlobal('fetch', vi.fn());
    render(<JobCopyScreen />);
    toggleDataImport();
    const region = screen.getByRole('region', { name: 'データ取込' });
    expect(region.querySelector('.jc-data-import-purpose')?.textContent).toBe('課金のCSVや媒体の本文をこの画面に読み込むための作業用です。');
    fireEvent.click(within(region).getByRole('button', { name: '閉じる' }));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'その他' }));
    fireEvent.click(screen.getByRole('button', { name: 'その他' }));
    expect(screen.getByRole('button', { name: 'HubSpot の求人に戻す' }).hasAttribute('aria-pressed')).toBe(false);
  });

  it('opens the external-text check from データ取込 and returns to くわしい分析', async () => {
    vi.stubGlobal('fetch', vi.fn());
    render(<JobCopyScreen />);
    toggleDataImport();
    expect(document.getElementById('job-copy-data-import')?.hasAttribute('hidden')).toBe(false);
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: '外部文面を照合する' })); await Promise.resolve(); });
    expect(document.getElementById('job-copy-data-import')?.hasAttribute('hidden')).toBe(true);
    const receive = document.querySelector('[id$="-panel-receive"]');
    expect(receive?.hasAttribute('hidden')).toBe(false);
    expect(within(receive as HTMLElement).getByLabelText('受け取った文面')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'くわしい分析に戻る' }));
    expect(receive?.hasAttribute('hidden')).toBe(true);
    expect(within(screen.getByRole('tablist', { name: '求人管理の機能' })).getByRole('tab', { name: '本文と画像' }).getAttribute('aria-selected')).toBe('true');
  });

  it('puts billing CSV rows on the timeline lane and the period table, matched on media + account login ID + job ID', async () => {
    vi.stubGlobal('fetch', vi.fn());
    render(<JobCopyScreen />);
    openOtherAnalysis('タイムライン');
    // 取り込む前: demo-001 は HRハッカー実績の 3万円（09-01〜09-14）
    expect(within(periodTable()).getAllByRole('row')[1]?.textContent).toContain('3万円');
    expect(screen.queryByText('読み込んだ課金CSVはこの画面を開いている間だけ表示します。再読み込みすると消えます。')).toBeNull();
    toggleDataImport();
    // HRハッカーの行は媒体求人IDが 8 桁でないため使わない。Airワークの行は 口座ログインID + 求人ID で結びつく。
    upload('媒体,店舗ID,媒体求人ID,期間開始,期間終了,金額（円・税込）\nHRハッカー,DEMO-SHOP-01,DEMO-HRH-001,2026-09-01,2026-09-14,33000\nAirワーク,DEMO-ACCOUNT-01,DEMO-AIR-002,2026-09-05,2026-09-30,40000\nAirワーク,OTHER-ACCOUNT,DEMO-AIR-004,2026-09-05,2026-09-30,1000');
    await screen.findByText('2. 列の対応を確かめる');
    fireEvent.click(screen.getByRole('button', { name: '求人と照合する' }));
    const counts = within(screen.getByLabelText('照合結果の件数'));
    expect(counts.getByText('値に誤り').nextElementSibling?.textContent).toBe('1行');
    expect(counts.getByText('一覧に無い').nextElementSibling?.textContent).toBe('1行');
    fireEvent.click(screen.getByRole('button', { name: '一致した1行を課金として反映' }));
    await screen.findByText(/課金CSVの 1 期間を反映中/u);
    // demo-001 の課金は HRハッカー実績のまま
    expect([...lane('課金').querySelectorAll('.jt-billing')].map(bar => bar.textContent)).toEqual(['架空 3万円', '架空 4万5,000円', '架空 1万2,000円']);
    // demo-002（Airワーク）は HRハッカー実績が無く、CSV だけが課金レーンに出る
    const airJob = [...document.querySelectorAll<HTMLButtonElement>('.jc-job')].find(button => button.textContent.includes('倉庫内ピッキングスタッフ'));
    if (!airJob) throw new Error('missing demo-job-002');
    fireEvent.click(airJob);
    if (!screen.queryByRole('dialog', { name: 'くわしい分析' })) openOtherAnalysis('タイムライン');
    await waitFor(() => { expect(lane('課金').textContent).toContain('4万円'); });
    // 横断比較の課金合計にも同じ値が入る
    fireEvent.click(screen.getByRole('button', { name: '横断比較' }));
    const overviewRow = [...within(screen.getByRole('region', { name: '求人の横断比較の表' })).getAllByRole('row')].find(row => row.textContent.includes('倉庫内ピッキングスタッフ'));
    expect(overviewRow?.textContent).toContain('4万円');
    expect(document.body.textContent).not.toMatch(/効果|確実に|必ず|100%/u);
  });
});
