// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { FlowPractice } from '../../generated/FlowPractice';
import { FlowPracticePanel, PRACTICE_FIXTURE } from './FlowPractice';
import { HANDOVER_FIXTURE } from './PracticeHandover';
import { PracticeTasks, TASKS_FIXTURE } from './FlowPracticeTasks';
import { RECORDINGS_FIXTURE } from './PracticeRecordings';
import { parseAdminRoute } from './route';

const calls: { url: string; method: string; body: unknown }[] = [];

async function show(data: Partial<FlowPractice> = {}, write?: { status: number; body: unknown }) {
  window.history.replaceState(null, '', '/app/admin?view=flow-practice');
  calls.length = 0;
  vi.stubGlobal('fetch', vi.fn((url: string, init?: RequestInit) => {
    const method = init?.method ?? 'GET';
    if (url.includes('/handover') || url.includes('/first-mtg')) return Promise.resolve(new Response(JSON.stringify(HANDOVER_FIXTURE), { status: 200, headers: { 'content-type': 'application/json' } }));
    if (url.startsWith('/api/flow/practice/tasks')) {
      return Promise.resolve(new Response(JSON.stringify(TASKS_FIXTURE), { status: 200, headers: { 'content-type': 'application/json' } }));
    }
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

  it('「できなかった」文は、もう一度送れる', async () => {
    await show();
    click('もう一度送る');
    await vi.waitFor(() => { expect(calls.at(-1)?.url).toBe('/api/flow/practice/resend'); });
    expect(calls.at(-1)?.body).toEqual({ deal_id: '7001', draft_id: '初回MTGの案内@2027-01-13T14:00' });
  });

  it('作れる取引のボタンを出し、押すと 1 回だけ送る', async () => {
    const deal = { ...PRACTICE_FIXTURE.deals[0], can_make: [{ kind: 'delivery', label: '納品管理の取引' }, { kind: 'billing', label: '計上の取引' }] } as FlowPractice['deals'][number];
    const made = { ...deal, id: '7009', name: '【練習】納品_架空運輸', made: '納品管理の取引', can_make: [] };
    await show({ deals: [deal] }, { status: 200, body: { ...PRACTICE_FIXTURE, deals: [deal, made] } });
    click('納品管理の取引を作る');
    click('納品管理の取引を作る');
    expect(await screen.findByText('HR_HR が作った納品管理の取引')).toBeTruthy();
    const posts = calls.filter((c) => c.method === 'POST');
    expect(posts).toEqual([{ url: '/api/flow/practice/make', method: 'POST', body: { deal_id: '7001', kind: 'delivery' } }]);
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
      if (url.includes('/handover') || url.includes('/first-mtg')) return Promise.resolve(new Response(JSON.stringify(HANDOVER_FIXTURE), { status: 200, headers: { 'content-type': 'application/json' } }));
      if (url.startsWith('/api/flow/practice/tasks')) return Promise.resolve(new Response(JSON.stringify(TASKS_FIXTURE), { status: 200, headers: { 'content-type': 'application/json' } }));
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

  it('録画: 言葉の一覧は伏せて始まり、場の後に全部消せる', async () => {
    await show();
    vi.stubGlobal('fetch', vi.fn((url: string, init?: RequestInit) => {
      calls.push({ url, method: init?.method ?? 'GET', body: typeof init?.body === 'string' ? JSON.parse(init.body) as unknown : null });
      const body = url.includes('/handover') || url.includes('/first-mtg') ? HANDOVER_FIXTURE : url.startsWith('/api/flow/practice/tasks') ? TASKS_FIXTURE : url.endsWith('/forget') ? { deal_id: '7001' } : url.includes('/recordings') ? RECORDINGS_FIXTURE : { ...PRACTICE_FIXTURE, borrowed: [] };
      return Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } }));
    }));
    fireEvent.change(screen.getByLabelText('練習の取引'), { target: { value: '7001' } });
    await screen.findByTestId('part-first');
    expect(document.body.textContent).not.toContain('星野');
    expect(document.body.textContent).not.toContain('森（');
    expect(document.body.textContent).toContain('機械では探せない言葉が 1 個');
    click('言葉の一覧を見る');
    expect(document.body.textContent).toContain('星野');
    click('全部消す（言葉の一覧も）');
    await vi.waitFor(() => { expect(screen.queryByTestId('borrowed')).toBeNull(); });
    expect(calls.find((c) => c.url.endsWith('/forget'))?.body).toEqual({ deal_id: '7001' });
    expect(document.body.textContent).not.toContain('星野');
  });

  it('録画: 取引を選ぶと進みを並べ、最後まで読むまで OK は押せない', async () => {
    await show();
    vi.stubGlobal('fetch', vi.fn((url: string, init?: RequestInit) => {
      calls.push({ url, method: init?.method ?? 'GET', body: typeof init?.body === 'string' ? JSON.parse(init.body) as unknown : null });
      const body = url.includes('/handover') || url.includes('/first-mtg') ? HANDOVER_FIXTURE : url.startsWith('/api/flow/practice/tasks') ? TASKS_FIXTURE : url.includes('/text') ? { text: 'お客様A: 架空の発言', hash: 'h-1', hints: ['佐々さん（2 回）'] } : RECORDINGS_FIXTURE;
      return Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } }));
    }));
    // jsdom は高さを持たないので、まだ下に続きがある形にする
    const height = vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockReturnValue(1000);
    fireEvent.change(screen.getByLabelText('練習の取引'), { target: { value: '7001' } });
    const first = within(await screen.findByTestId('part-first'));
    expect(first.queryByRole('button', { name: /作る/ })).toBeNull();
    fireEvent.click(first.getByRole('button', { name: '読む' }));
    const ok = await first.findByRole('button', { name: /残っていない。OK/ });
    expect((ok as HTMLButtonElement).disabled).toBe(true);
    expect(document.body.textContent).toContain('佐々さん（2 回）');
    height.mockReturnValue(0);
    fireEvent.scroll(first.getByRole('region'));
    fireEvent.click(ok);
    await vi.waitFor(() => { expect(calls.at(-1)?.url).toBe('/api/flow/practice/recordings/ok'); });
    expect(calls.at(-1)?.body).toEqual({ deal_id: '7001', part: 'first', hash: 'h-1', ok: true });
    height.mockRestore();
  });
});

describe('練習の「やること」', () => {
  async function open(list: typeof TASKS_FIXTURE, post: typeof TASKS_FIXTURE = list) {
    calls.length = 0;
    vi.stubGlobal('fetch', vi.fn((url: string, init?: RequestInit) => {
      calls.push({ url, method: init?.method ?? 'GET', body: typeof init?.body === 'string' ? JSON.parse(init.body) as unknown : null });
      return Promise.resolve(new Response(JSON.stringify(init?.method === 'POST' ? post : list), { status: 200, headers: { 'content-type': 'application/json' } }));
    }));
    render(<PracticeTasks fixture={false} />);
    await vi.waitFor(() => { expect(screen.queryByText('作っています…')).toBeNull(); });
  }

  it('だれに・いつまでに・何をする行かを並べ、済みにすると返ってきた一覧に変わる', async () => {
    const [sv, fs] = TASKS_FIXTURE.list.tasks;
    if (sv === undefined || fs === undefined) throw new Error('見本がありません');
    await open(TASKS_FIXTURE, { ...TASKS_FIXTURE, list: { ...TASKS_FIXTURE.list, tasks: [sv] }, done: [fs] });
    expect(document.body.textContent).toContain('架空 責任者');
    expect(screen.getAllByRole('button', { name: '済みにする' })).toHaveLength(1);
    click('済みにする');
    expect(await screen.findByText('済みにしたもの（1 件）')).toBeTruthy();
    expect(calls.at(-1)).toEqual({ url: '/api/flow/practice/tasks/done', method: 'POST', body: { key: fs.key, done: true } });
  });

  it('行が無いことと、まだ作れていないことを分けて出す', async () => {
    await open({ ...TASKS_FIXTURE, list: { ...TASKS_FIXTURE.list, tasks: [], as_of: '' } });
    expect(document.body.textContent).toContain('まだ作れていません');
    cleanup();
    await open({ ...TASKS_FIXTURE, list: { ...TASKS_FIXTURE.list, tasks: [] } });
    expect(document.body.textContent).toContain('今のステージで出る行はありません');
    expect(document.body.textContent).not.toContain('読めなかった決まりがあります');
    cleanup();
    await open({ ...TASKS_FIXTURE, list: { ...TASKS_FIXTURE.list, tasks: [], unread_rules: 1 } });
    expect(document.body.textContent).toContain('読めなかった決まりがあります');
  });

  it('練習の日付と実際の日付を並べ、押した行き先へ進める・戻す', async () => {
    await open(TASKS_FIXTURE);
    expect(screen.getByTestId('practice-clock').textContent).toBe('練習の日付: 2027-01-06（実際は 2027-01-05）');
    click('商談の日（2027-01-12）');
    await vi.waitFor(() => { expect(calls.at(-1)).toEqual({ url: '/api/flow/practice/clock', method: 'PUT', body: { date: '2027-01-12' } }); });
    await vi.waitFor(() => { expect(screen.queryByText('作っています…')).toBeNull(); });
    click('実際の日付に戻す');
    await vi.waitFor(() => { expect(calls.at(-1)?.body).toEqual({ date: '' }); });
  });
});
