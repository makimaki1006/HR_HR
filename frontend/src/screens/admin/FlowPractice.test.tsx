// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { FlowPractice } from '../../generated/FlowPractice';
import { FlowPracticePanel, PRACTICE_FIXTURE } from './FlowPractice';
import { parseAdminRoute } from './route';

const calls: { url: string; method: string; body: unknown }[] = [];

async function show(data: Partial<FlowPractice> = {}, write?: { status: number; body: unknown }) {
  window.history.replaceState(null, '', '/app/admin?view=flow-practice');
  calls.length = 0;
  vi.stubGlobal('fetch', vi.fn((url: string, init?: RequestInit) => {
    const method = init?.method ?? 'GET';
    calls.push({ url, method, body: typeof init?.body === 'string' ? JSON.parse(init.body) as unknown : null });
    const r = method === 'GET' || write === undefined ? { status: 200, body: { ...PRACTICE_FIXTURE, ...data } } : write;
    return Promise.resolve(new Response(JSON.stringify(r.body), { status: r.status, headers: { 'content-type': 'application/json' } }));
  }));
  render(<FlowPracticePanel />);
  await screen.findByRole('heading', { name: '練習の枠' });
}
const click = (name: string) => { fireEvent.click(screen.getByRole('button', { name })); };

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

describe('練習の枠', () => {
  it('URL で開き、枠の中のステージと HubSpot のステージ、動かせない理由を並べる', async () => {
    expect(parseAdminRoute('?view=flow-practice')).toEqual({ view: 'flow-practice' });
    await show();
    const text = document.body.textContent;
    expect(text).toContain('枠の中: アポ日確定（HubSpot: 未済）');
    expect(text).toContain('動かせません: 取引名に【練習】が入っていません');
    expect(screen.getByTestId('practice-state').textContent).toContain('動かせます');
  });

  it('止めると送り、返ってきた状態に変わる', async () => {
    const stopped = { ...PRACTICE_FIXTURE, ready: false, stopped: true, stop_by: 'owner@example.com', stop_at: '2027-01-05T03:00:00Z' };
    await show({}, { status: 200, body: stopped });
    click('止める');
    expect(await screen.findByRole('button', { name: '再開する' })).toBeTruthy();
    expect(calls.at(-1)).toEqual({ url: '/api/flow/practice/stop', method: 'PUT', body: { stopped: true } });
    expect(screen.getByTestId('practice-state').textContent).toContain('止めています');
  });

  it('足せなかった理由を出し、一覧は変えない', async () => {
    await show({}, { status: 422, body: { message: '取引名に【練習】が入っていません。足していません' } });
    fireEvent.change(screen.getByLabelText(/取引の番号/), { target: { value: ' 7009 ' } });
    click('足す');
    expect((await screen.findByRole('alert')).textContent).toContain('足していません');
    expect(calls.at(-1)?.body).toEqual({ deal_id: '7009' });
    expect(screen.getAllByRole('button', { name: '外す' })).toHaveLength(2);
  });

  it('「分からない」だけに、確かめた結果と番号を入れられる', async () => {
    await show();
    expect(screen.getAllByRole('button', { name: 'できていた' })).toHaveLength(1);
    fireEvent.change(screen.getByLabelText(/できた物の番号/), { target: { value: 'm-9' } });
    click('できていた');
    await vi.waitFor(() => { expect(calls.at(-1)?.url).toBe('/api/flow/practice/settle'); });
    expect(calls.at(-1)?.body).toEqual({ deal_id: '7001', drafter: 'practice_meeting', draft_id: '会議@2027-01-06T14:00', done: true, result: '', made: 'm-9' });
  });

  it('HRハッカーの CSV を並べ、作り直すと取引と求人票の番号を送る', async () => {
    await show({}, { status: 200, body: PRACTICE_FIXTURE });
    expect(document.body.textContent).toContain('HRハッカーに入れる CSV');
    expect(screen.getByRole('button', { name: 'CSV を受け取る' })).toBeTruthy();
    fireEvent.change(screen.getByLabelText('作り直す取引'), { target: { value: ' 7001 ' } });
    fireEvent.change(screen.getByLabelText('作り直す求人票'), { target: { value: '8001' } });
    click('原稿から作り直す');
    await vi.waitFor(() => { expect(calls.at(-1)?.url).toBe('/api/flow/practice/hrhacker'); });
    expect(calls.at(-1)?.body).toEqual({ deal_id: '7001', listing_id: '8001' });
  });

  it('CSV を渡せなかった理由を出す', async () => {
    window.history.replaceState(null, '', '/app/admin?view=flow-practice');
    vi.stubGlobal('fetch', vi.fn((url: string) => {
      const body = url.includes('hrhacker-csv') ? { message: '求人id が入っています。CSV は渡していません' } : PRACTICE_FIXTURE;
      return Promise.resolve(new Response(JSON.stringify(body), { status: url.includes('hrhacker-csv') ? 422 : 200, headers: { 'content-type': 'application/json' } }));
    }));
    render(<FlowPracticePanel />);
    fireEvent.click(await screen.findByRole('button', { name: 'CSV を受け取る' }));
    expect((await screen.findByRole('alert')).textContent).toContain('CSV は渡していません');
  });

  it('足りない設定を並べる', async () => {
    await show({ ready: false, on: false, problems: ['全体のスイッチが切れています'] });
    expect(screen.getByRole('alert').textContent).toContain('スイッチが切れています');
    expect(screen.getByTestId('practice-state').textContent).toContain('まだ動きません');
  });
});
