// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AutoDraftPanel } from '../jobgen/AutoDraftPanel';
import type { AutoRun } from '../jobgen/autoRuns';
import { DealDrafts } from './DealDrafts';

const RUN = '00000000-0000-4000-8000-00000000000a';
const run = (over: Partial<AutoRun> = {}): AutoRun => ({
  id: RUN, stage: 'first', title: '合成の配送職', created_by: 'member@example.invalid', created_at: '2026-12-01T00:00:00Z',
  updated_at: '2026-12-01T00:05:00Z', status: 'done', base_run_id: '', error: '', deal_id: '901', ...over,
});
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

/** 偽の API。求人を作る POST の中身を posts に残す。 */
function mockApi(runs: AutoRun[], options: { dealStatus?: number; deal?: Promise<Response>; opened?: Partial<AutoRun> } = {}) {
  const posts: Record<string, string>[] = [];
  const paths: string[] = [];
  vi.stubGlobal('fetch', vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
    const path = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    paths.push(path);
    if (path.includes('/api/crm/workspace/deals/')) return options.deal ?? Promise.resolve(options.dealStatus ? json({ error_kind: 'x' }, options.dealStatus) : json({ deal: { id: '901', name: '合成物流の契約' } }));
    if (init?.method === 'POST') { posts.push(JSON.parse(init.body as string) as Record<string, string>); return Promise.resolve(json({ status: 'ok', id: RUN }, 202)); }
    if (path.includes(`/runs/${RUN}`)) return Promise.resolve(json({ status: 'ok', run: { ...run(options.opened), result: { source_text: '合成', facts: [], facts_text: '', hrhacker: {} } } }));
    return Promise.resolve(json({ status: 'ok', runs }));
  }));
  return { posts, paths };
}
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

describe('案件のページの「求人の初稿」', () => {
  it('まだ無い案件でも、その案件の求人を作る画面へ行ける', async () => {
    const { paths } = mockApi([]);
    render(<DealDrafts dealId="901" />);
    expect(await screen.findByText(/まだありません/)).toBeTruthy();
    expect(paths).toEqual(['/api/jobgen/auto/runs?deal=901']);
    expect(screen.getByRole('link', { name: '求人の初稿を作る（新しいタブ）' }).getAttribute('href')).toBe('/app/jobgen?deal=901');
  });
  it('できたものは開け、作成中と止まったものは状態を出す。4 件目からは畳む', async () => {
    mockApi([
      run(), run({ id: 'b', status: 'running', step: '文章を書く' }), run({ id: 'c', status: 'failed', error: '混み合っています' }), run({ id: 'd', title: '四つ目の職種' }),
    ]);
    render(<DealDrafts dealId="901" />);
    const link = await screen.findByRole('link', { name: '合成の配送職の初稿を開く（新しいタブ）' });
    expect(link.getAttribute('href')).toBe(`/app/jobgen?deal=901&run=${RUN}`);
    expect(screen.getByText('作成中：文章を書く')).toBeTruthy();
    expect(screen.getByText('止まりました：混み合っています')).toBeTruthy();
    expect(screen.queryByText('四つ目の職種')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'ほか 1件 ▾' }));
    expect(screen.getByText('四つ目の職種')).toBeTruthy();
  });
});

describe('求人票生成の「裏で作る」を案件から開いたとき', () => {
  const fill = () => { fireEvent.change(screen.getByRole('textbox', { name: '顧客の求人票' }), { target: { value: '合成の求人票' } }); };
  it('案件の名前を出し、案件 ID つきで作り始める', async () => {
    const { posts, paths } = mockApi([]);
    render(<AutoDraftPanel onOpen={vi.fn()} dealId="901" />);
    expect(await screen.findByText('案件：合成物流の契約')).toBeTruthy();
    expect(screen.getByRole('link', { name: '← 案件のページに戻る' }).getAttribute('href')).toBe('/app/job-copy?deal=901');
    fill();
    fireEvent.click(screen.getByRole('button', { name: '初稿を作る' }));
    await waitFor(() => { expect(posts).toHaveLength(1); });
    expect(posts[0]).toMatchObject({ stage: 'first', posting_text: '合成の求人票', deal_id: '901' });
    expect(paths.filter(path => path.startsWith('/api/jobgen/auto/runs?')).every(path => path.endsWith('?deal=901'))).toBe(true);
  });
  it('案件なしでは今までと同じ中身を送り、案件の情報を読まない', async () => {
    const { posts, paths } = mockApi([run()]);
    render(<AutoDraftPanel onOpen={vi.fn()} />);
    expect((await screen.findByRole('link', { name: '↗ 案件を開く' })).getAttribute('href')).toBe('/app/job-copy?deal=901');
    fill();
    fireEvent.click(screen.getByRole('button', { name: '初稿を作る' }));
    await waitFor(() => { expect(posts).toHaveLength(1); });
    expect(posts[0]).toEqual({ stage: 'first', title: '', posting_text: '合成の求人票', mtg_text: '' });
    expect(paths.some(path => path.includes('/api/crm/'))).toBe(false);
  });
  it('見られない案件では作り始められない', async () => {
    mockApi([], { dealStatus: 403 });
    render(<AutoDraftPanel onOpen={vi.fn()} dealId="901" />);
    fill();
    expect(await screen.findByText(/この案件を開けません/)).toBeTruthy();
    expect(screen.getByRole('button', { name: '初稿を作る' }).hasAttribute('disabled')).toBe(true);
  });
  it('案件を確かめている間は、初稿も完全体も作り始められない', async () => {
    let answer: (r: Response) => void = () => undefined;
    const { posts } = mockApi([run()], { deal: new Promise<Response>(resolve => { answer = resolve; }) });
    render(<AutoDraftPanel onOpen={vi.fn()} dealId="901" />);
    fill();
    fireEvent.click(await screen.findByRole('button', { name: '初回MTGで完全体を作る' }));
    fireEvent.change(screen.getByRole('textbox', { name: '初回MTGの文字起こし・メモ' }), { target: { value: '合成のMTG' } });
    expect(screen.getByText('案件を確かめています…')).toBeTruthy();
    const buttons = ['初稿を作る', 'この初稿を土台に作る'].map(name => screen.getByRole('button', { name }));
    expect(buttons.map(b => b.hasAttribute('disabled'))).toEqual([true, true]);
    answer(json({ deal: { id: '901', name: '合成物流の契約' } }));
    await screen.findByText('案件：合成物流の契約');
    expect(buttons.map(b => b.hasAttribute('disabled'))).toEqual([false, false]);
    expect(screen.queryByText('案件を確かめています…')).toBeNull();
    expect(posts).toHaveLength(0);
  });
  it('HubSpot の障害で案件を確かめられないときは、そう出したうえで作り始められる', async () => {
    const { posts } = mockApi([], { dealStatus: 502 });
    render(<AutoDraftPanel onOpen={vi.fn()} dealId="901" />);
    fill();
    expect(await screen.findByText(/案件を確かめられていません/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '初稿を作る' }));
    await waitFor(() => { expect(posts).toHaveLength(1); });
    expect(posts[0]).toMatchObject({ deal_id: '901' });
  });
  it('案件のページの「開く」から来たら結果を読み込む。別の案件のものは開かない', async () => {
    mockApi([run()]);
    const onOpen = vi.fn();
    render(<AutoDraftPanel onOpen={onOpen} dealId="901" runId={RUN} />);
    await waitFor(() => { expect(onOpen).toHaveBeenCalledTimes(1); });
    cleanup();
    mockApi([], { opened: { deal_id: '902' } });
    const other = vi.fn();
    render(<AutoDraftPanel onOpen={other} dealId="901" runId={RUN} />);
    expect(await screen.findByText(/この案件で作った求人ではない/)).toBeTruthy();
    expect(other).not.toHaveBeenCalled();
  });
});
