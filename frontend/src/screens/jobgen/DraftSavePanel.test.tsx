// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ConsultingTesterContext } from '../../shell/consultingTester';
import { DraftSavePanel } from './DraftSavePanel';
import { JobgenScreen, JobgenView } from './JobgenScreen';
import { draftFixture, versionsFixture } from '../job-copy/draftFixtures.test-helper';
import fixtures from '../../generated/jobgen/fixtures.json';
import { initialState, type PipelineState } from './state';
import { createPipelineController } from './pipeline';
import { createStore } from './store';
import type { PostFn } from './api';
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });
it('explicitly selects a job and saves all 84 values and facts, retaining source kind when the input tab changes', async () => {
  const data = versionsFixture(); const bodies: unknown[] = [];
  const fetchMock = vi.fn((url: string, init?: RequestInit) => {
    const value = url.endsWith('/versions') ? data : init?.method === 'POST' ? { status:'saved', draft:draftFixture(), revision:'b'.repeat(64) } : { status:'ready', listings:[data.listing], total:1, titles:[], offset:0, next_offset:null, refreshing:false, refresh_failed:false, index_built_at:'2026-10-11T00:00:00Z' };
    if (init?.method === 'POST') bodies.push(JSON.parse(typeof init.body === 'string' ? init.body : '{}'));
    return Promise.resolve(new Response(JSON.stringify(value),{status:200,headers:{'Content-Type':'application/json'}}));
  }); vi.stubGlobal('fetch',fetchMock);
  const state = { ...initialState(), kind:'pdf' as const, sourceKind:'csv' as const, hrhackerCreatedAt:'2026-10-10T00:00:00Z', sourceText:fixtures.source_text, rawSourceText:'職種,給与\r\n配送,270000　', facts:fixtures.responses.extract.facts, hrhacker:{...fixtures.responses.hrhacker,row:draftFixture().row}, status:{...initialState().status,hrhacker:'review' as const} };
  render(<DraftSavePanel s={state} />); expect(fetchMock).not.toHaveBeenCalled(); fireEvent.click(screen.getByRole('button',{name:'保存先の求人を選ぶ'})); await waitFor(() => { expect(screen.getByRole('button',{name:'架空配送スタッフの本文を見る'})).toBeTruthy(); });
  expect(bodies).toHaveLength(0); fireEvent.click(screen.getByRole('button',{name:'架空配送スタッフの本文を見る'})); await waitFor(() => { expect(screen.getByRole('button',{name:'この求人に案を保存'})).toBeTruthy(); }); fireEvent.click(screen.getByRole('button',{name:'この求人に案を保存'}));
  await waitFor(() => { expect(screen.getByRole('link',{name:'案件管理で今の版と案を比べる'})).toBeTruthy(); });
  expect(bodies).toHaveLength(1); expect(bodies[0]).toMatchObject({base_revision:'a'.repeat(64),source_kind:'csv',original_source_text:'職種,給与\r\n配送,270000　',created_at:'2026-10-10T00:00:00Z',row:{'基本給与 最小':'270000','基本給与 最大':'300000'},source_text:fixtures.source_text,facts:fixtures.responses.extract.facts}); expect(Object.keys((bodies[0] as {row:Record<string,string>}).row)).toHaveLength(84);
});
it.each<[string, Partial<PipelineState>]>([
  ['元データの読み取り中', { normalizing: true }],
  ['生成中', { running: true }],
  ...(['stale', 'wait', 'run', 'fail'] as const).map(status => [`工程が${status}`, { status: { ...initialState().status, hrhacker: status } }] as [string, Partial<PipelineState>]),
  ['事実が未取得', { facts: null }],
  ['生成日時が未取得', { hrhackerCreatedAt: null }],
  ['案が未取得', { hrhacker: null }],
])('保存先を選んでも%sの案は保存できない', async (_, invalid) => {
  const data = versionsFixture();
  const fetchMock = vi.fn((url: string, init?: RequestInit) => Promise.resolve(new Response(JSON.stringify(url.endsWith('/versions') ? data : init?.method === 'POST' ? { status: 'saved', draft: draftFixture(), revision: 'b'.repeat(64) } : { status: 'ready', listings: [data.listing], total: 1, titles: [], offset: 0, next_offset: null, refreshing: false, refresh_failed: false, index_built_at: '2026-10-11T00:00:00Z' }), { status: 200, headers: { 'Content-Type': 'application/json' } })));
  vi.stubGlobal('fetch', fetchMock);
  const state: PipelineState = { ...initialState(), sourceText: fixtures.source_text, sourceKind: 'csv', hrhackerCreatedAt: '2026-10-10T00:00:00Z', facts: fixtures.responses.extract.facts, hrhacker: fixtures.responses.hrhacker, status: { ...initialState().status, hrhacker: 'done' } };
  const { rerender } = render(<DraftSavePanel s={state} />);
  fireEvent.click(screen.getByRole('button', { name: '保存先の求人を選ぶ' }));
  await waitFor(() => { expect(screen.getByRole('button', { name: '架空配送スタッフの本文を見る' })).toBeTruthy(); });
  fireEvent.click(screen.getByRole('button', { name: '架空配送スタッフの本文を見る' }));
  await waitFor(() => { expect(screen.getByRole('button', { name: 'この求人に案を保存' }).hasAttribute('disabled')).toBe(false); });
  rerender(<DraftSavePanel s={{ ...state, ...invalid }} />);
  const save = screen.getByRole('button', { name: 'この求人に案を保存' });
  expect(save.hasAttribute('disabled')).toBe(true);
  fireEvent.click(save);
  expect(fetchMock.mock.calls.filter(([, init]) => init?.method === 'POST')).toHaveLength(0);
  rerender(<DraftSavePanel s={state} />);
  expect(screen.getByRole('button', { name: 'この求人に案を保存' }).hasAttribute('disabled')).toBe(false);
  fireEvent.click(screen.getByRole('button', { name: 'この求人に案を保存' }));
  await waitFor(() => { expect(screen.getByRole('link', { name: '案件管理で今の版と案を比べる' })).toBeTruthy(); });
  expect(fetchMock.mock.calls.filter(([, init]) => init?.method === 'POST')).toHaveLength(1);
});
it('reading a new multi-job file clears the earlier row and preserves its new input kind', async () => {
  const store = createStore<PipelineState>({...initialState(),sourceText:'営業',hrhacker:fixtures.responses.hrhacker,facts:fixtures.responses.extract.facts});
  const post = vi.fn().mockResolvedValue({ok:true,data:{jobs:[{source_text:'配送',title_hint:'配送'},{source_text:'事務',title_hint:'事務'}]}}) as PostFn;
  const ctl = createPipelineController({store,post}); await ctl.normalize({kind:'csv',text:'職種名\n配送\n事務'}); expect(store.get().hrhacker).toBeNull(); expect(store.get().sourceText).toBe(''); expect(store.get().sourceKind).toBe('csv'); ctl.pickJob(1); expect(store.get().sourceText).toBe('事務'); expect(store.get().rawSourceText).toBe('職種名\n配送\n事務');
});

it.each([
  ['その案件の求人', ['901'], false],
  ['別の案件の求人', ['902'], true],
  ['案件の無い求人', [], true],
])('案件の案を%sに保存するとき、案件が違えば確かめてから保存する', async (_, dealIds, asks) => {
  const data = versionsFixture();
  const fetchMock = vi.fn((url: string, init?: RequestInit) => Promise.resolve(new Response(JSON.stringify(url.endsWith('/versions') ? data : init?.method === 'POST' ? { status: 'saved', draft: draftFixture(), revision: 'b'.repeat(64) } : { status: 'ready', listings: [{ ...data.listing, deal_ids: dealIds }], total: 1, titles: [], offset: 0, next_offset: null, refreshing: false, refresh_failed: false, index_built_at: '2026-10-11T00:00:00Z' }), { status: 200, headers: { 'Content-Type': 'application/json' } })));
  vi.stubGlobal('fetch', fetchMock);
  const posts = () => fetchMock.mock.calls.filter(([, init]) => init?.method === 'POST').length;
  const state: PipelineState = { ...initialState(), sourceText: fixtures.source_text, hrhackerCreatedAt: '2026-10-10T00:00:00Z', facts: fixtures.responses.extract.facts, hrhacker: fixtures.responses.hrhacker, status: { ...initialState().status, hrhacker: 'done' } };
  render(<DraftSavePanel s={state} dealId="901" />);
  fireEvent.click(screen.getByRole('button', { name: '保存先の求人を選ぶ' }));
  const pick = async () => { fireEvent.click(await screen.findByRole('button', { name: '架空配送スタッフの本文を見る' })); return screen.findByRole('button', { name: 'この求人に案を保存' }); };
  let save = await pick();
  expect(screen.queryByText(/案を作った案件の求人として登録されていません/) !== null).toBe(asks);
  if (asks) {
    fireEvent.click(save);
    expect(save.hasAttribute('disabled')).toBe(true);
    expect(posts()).toBe(0);
    fireEvent.click(screen.getByRole('checkbox', { name: '保存先はこの求人で合っている' }));
    expect(save.hasAttribute('disabled')).toBe(false);
    // 選び直したら、もう一度確かめる。
    await pick();
    await waitFor(() => { expect(screen.getByRole<HTMLInputElement>('checkbox', { name: '保存先はこの求人で合っている' }).checked).toBe(false); });
    fireEvent.click(screen.getByRole('checkbox', { name: '保存先はこの求人で合っている' }));
    save = screen.getByRole('button', { name: 'この求人に案を保存' });
  }
  fireEvent.click(save);
  await waitFor(() => { expect(posts()).toBe(1); });
});
it('案件から開いたときだけ、案件に残らない作り方を畳む', () => {
  vi.stubGlobal('fetch', vi.fn(() => Promise.resolve(new Response('{}', { status: 200 }))));
  const store = createStore(initialState());
  const ctl = createPipelineController({ store, post: vi.fn() as PostFn });
  const summary = 'この画面で工程を進めて作る（作ったものは案件に残りません）';
  try {
    window.history.replaceState(null, '', '/app/jobgen?deal=901');
    render(<ConsultingTesterContext.Provider value><JobgenView s={store.get()} ctl={ctl} /></ConsultingTesterContext.Provider>);
    expect(screen.getByText(summary).closest('details')?.open).toBe(false);
    cleanup();
    window.history.replaceState(null, '', '/app/jobgen');
    render(<JobgenView s={store.get()} ctl={ctl} />);
    expect(screen.queryByText(summary)).toBeNull();
  } finally { window.history.replaceState(null, '', '/'); }
});
it('テスターでない人が案件つきの URL を開いても、案件なしの画面と同じ。テスターと分かったら案件の欄になる', async () => {
  const fetchMock = vi.fn((url: string) => Promise.resolve(new Response(JSON.stringify(url.includes('/auto/runs') ? { status: 'ok', runs: [] } : { deal: { name: '合成の案件' } }), { status: 200 })));
  vi.stubGlobal('fetch', fetchMock);
  const store = createStore(initialState());
  const ctl = createPipelineController({ store, post: vi.fn() as PostFn });
  const page = (tester: boolean) => <ConsultingTesterContext.Provider value={tester}><JobgenView s={store.get()} ctl={ctl} onOpenAuto={vi.fn()} /></ConsultingTesterContext.Provider>;
  const urls = () => fetchMock.mock.calls.map(([url]) => url);
  try {
    window.history.replaceState(null, '', '/app/jobgen');
    const plain = render(page(false));
    await waitFor(() => { expect(urls()).toEqual(['/api/jobgen/auto/runs']); });
    const html = plain.container.innerHTML;
    cleanup();
    fetchMock.mockClear();
    window.history.replaceState(null, '', '/app/jobgen?deal=901&run=00000000-0000-4000-8000-000000000001');
    const { container, rerender } = render(page(false));
    await waitFor(() => { expect(urls()).toEqual(['/api/jobgen/auto/runs']); });
    expect(container.innerHTML).toBe(html);
    expect(screen.queryByRole('group', { name: '案件' })).toBeNull();
    rerender(page(true));
    expect(await screen.findByRole('group', { name: '案件' })).toBeTruthy();
    await waitFor(() => { expect(urls()).toContain('/api/jobgen/auto/runs?deal=901'); });
  } finally { window.history.replaceState(null, '', '/'); }
});

const json = (v: unknown, status = 200) => new Response(JSON.stringify(v), { status, headers: { 'content-type': 'application/json' } });
/** 画面全体を開く。nav は /api/nav の返事。 */
function openScreen(search: string, nav: () => Promise<Response>) {
  const fetchMock = vi.fn((url: string) => url.includes('/api/nav') ? nav() : Promise.resolve(json({ status: 'ok', runs: [], deal: { name: '合成の案件' } })));
  vi.stubGlobal('fetch', fetchMock);
  window.history.replaceState(null, '', `/app/jobgen${search}`);
  render(<JobgenScreen />);
  return () => fetchMock.mock.calls.map(([url]) => url);
}
const START = { name: '初稿を作る' };
const FAILED = '案件につないで始められるか確かめられませんでした';
/** 始められる欄 (裏で作る・この画面で進める) がどちらも無い。 */
const expectNothingToStart = () => {
  expect(screen.queryByRole('button', START)).toBeNull();
  expect(screen.queryByRole('textbox')).toBeNull();
  expect(document.getElementById('runAllBtn')).toBeNull();
};
describe('案件つきの URL: テスターか確かめてから始めさせる', () => {
  afterEach(() => { window.history.replaceState(null, '', '/'); });
  it('遅いとき: 分かるまで始められず、テスターと分かったら案件の欄を出す', async () => {
    let answer: (r: Response) => void = () => undefined;
    const urls = openScreen('?deal=901', () => new Promise(resolve => { answer = resolve; }));
    expect(screen.getByRole('status').textContent).toBe('確かめています');
    expectNothingToStart();
    await waitFor(() => { expect(urls()).toEqual(['/api/nav']); });
    answer(json({ consulting_tester: true }));
    expect(await screen.findByRole('group', { name: '案件' })).toBeTruthy();
    expect(screen.queryByText('確かめています')).toBeNull();
  });
  it.each([
    ['500', () => Promise.resolve(json({}, 500))],
    ['通信の失敗', () => Promise.reject(new TypeError('network'))],
    ['値が無い', () => Promise.resolve(json({}))],
  ])('読めなかったとき (%s): 始めさせず、読み直すと続けられる', async (_name, failure) => {
    let nav = failure;
    const urls = openScreen('?deal=901', () => nav());
    expect((await screen.findByRole('alert')).textContent).toBe(FAILED);
    expectNothingToStart();
    expect(urls()).toEqual(['/api/nav']);
    nav = () => Promise.resolve(json({ consulting_tester: true }));
    fireEvent.click(screen.getByRole('button', { name: 'もう一度読み込む' }));
    expect(await screen.findByRole('group', { name: '案件' })).toBeTruthy();
    expect(screen.queryByText(FAILED)).toBeNull();
  });
  it('テスター: 始めた実行に案件の ID が付く', async () => {
    openScreen('?deal=901', () => Promise.resolve(json({ consulting_tester: true })));
    await screen.findByText('案件：合成の案件');
    fireEvent.change(screen.getByRole('textbox', { name: '顧客の求人票' }), { target: { value: '合成の求人票' } });
    fireEvent.click(screen.getByRole('button', START));
    await waitFor(() => {
      const calls = vi.mocked(fetch).mock.calls;
      const post = calls.find(([, init]) => init?.method === 'POST');
      expect(JSON.parse(post?.[1]?.body as string)).toMatchObject({ deal_id: '901' });
    });
  });
  it('テスターでない: 案件なしの画面になる', async () => {
    const urls = openScreen('?deal=901', () => Promise.resolve(json({ consulting_tester: false })));
    expect(await screen.findByRole('button', START)).toBeTruthy();
    await waitFor(() => { expect(urls()).toEqual(['/api/nav', '/api/jobgen/auto/runs']); });
    expect(screen.queryByRole('group', { name: '案件' })).toBeNull();
    expect(document.querySelector('.jg-manual')).toBeNull();
  });
  it('?deal= が無い: 待たせず、/api/nav を呼ばない', async () => {
    const urls = openScreen('', () => new Promise(() => undefined));
    expect(screen.getByRole('button', START)).toBeTruthy();
    await waitFor(() => { expect(urls()).toEqual(['/api/jobgen/auto/runs']); });
  });
});

describe('「やること」の行から開いたとき (?from=): 引き継ぎを渡す', () => {
  afterEach(() => { window.history.replaceState(null, '', '/'); });
  // 全文 (契約の金額・困りごと入り) と、初稿に渡す欄
  const full = '【引き継ぎ】合成の取引\n2. プランと金額：合成プラン／¥900,000\n4. 困りごと：合成の困りごと';
  const groups = (jobFields: boolean) => [{ drafter: 'handover', label: '引き継ぎ', error: null, drafts: [
    { id: 'handover', body_text: full, fields: [] },
    ...(jobFields ? [{ id: 'job_fields', body_text: '職種：合成の職種\n募集の人数：2名', fields: [
      { label: '職種', current: '合成の職種', proposed: null, source: '商談メモの「職種」「合成の職種（合成の背景）」から取り出しました' },
      { label: '勤務地', current: null, proposed: null, source: '' },
      { label: '募集の人数', current: '2名', proposed: null, source: '' },
      { label: '引き継ぎの全文', current: full, proposed: null, source: '' },
    ] }] : []),
  ], hidden_drafts: 0, actions: [] }];
  function open(search: string, draft: () => Promise<Response>) {
    const fetchMock = vi.fn((url: string, _init?: RequestInit) => {
      if (url.includes('/api/nav')) return Promise.resolve(json({ consulting_tester: true }));
      if (url.includes('/api/flow/tasks/')) return draft();
      if (url === '/api/jobgen/auto/runs' && _init?.method === 'POST') return Promise.resolve(json({ status: 'ok', id: 'r1' }));
      return Promise.resolve(json({ status: 'ok', runs: [], deal: { name: '合成の案件' } }));
    });
    vi.stubGlobal('fetch', fetchMock);
    window.history.replaceState(null, '', `/app/jobgen${search}`);
    render(<JobgenScreen />);
    return fetchMock;
  }
  const READ = { name: '引き継ぎを読む' };
  it('押すと求人に使う欄と引き継ぎの全文を並べ、求人票の欄は変えない', async () => {
    const f = open('?deal=901&from=J19d%3A901%3A1700000000', () => Promise.resolve(json({ key: 'J19d:901:1700000000', built_at: '', groups: groups(true) })));
    fireEvent.click(await screen.findByRole('button', READ));
    expect((await screen.findByRole<HTMLTextAreaElement>('textbox', { name: '職種' })).value).toBe('合成の職種');
    expect(screen.getByRole<HTMLTextAreaElement>('textbox', { name: '募集の人数' }).value).toBe('2名');
    // 元の言い回しは根拠として見せるだけ
    expect(screen.getByText(/根拠：商談メモの「職種」「合成の職種（合成の背景）」/)).toBeTruthy();
    expect(screen.getByRole<HTMLTextAreaElement>('textbox', { name: '引き継ぎの全文' }).value).toBe(full);
    // 空の欄は並べない。求人票の欄は変えない
    expect(screen.queryByRole('textbox', { name: '勤務地' })).toBeNull();
    expect(screen.getByRole<HTMLTextAreaElement>('textbox', { name: '顧客の求人票' }).value).toBe('');
    expect(f.mock.calls.map(([u]) => u)).toContain('/api/flow/tasks/J19d%3A901%3A1700000000/draft');
  });
  it('消す・直すをしてから作ると、その欄だけを送る', async () => {
    const f = open('?deal=901&from=J19d%3A901%3A1700000000', () => Promise.resolve(json({ key: 'J19d:901:1700000000', built_at: '', groups: groups(true) })));
    fireEvent.click(await screen.findByRole('button', READ));
    fireEvent.change(await screen.findByRole('textbox', { name: '職種' }), { target: { value: '直した職種' } });
    fireEvent.click(screen.getByRole('button', { name: '募集の人数を消す' }));
    fireEvent.click(screen.getByRole('button', { name: 'この欄で初稿を作る' }));
    await waitFor(() => { expect(f.mock.calls.some(([u, i]) => u === '/api/jobgen/auto/runs' && i?.method === 'POST')).toBe(true); });
    const post = f.mock.calls.find(([u, i]) => u === '/api/jobgen/auto/runs' && i?.method === 'POST');
    const body = JSON.parse(post?.[1]?.body as string) as Record<string, unknown>;
    expect(body.handover_fields).toEqual([{ label: '職種', value: '直した職種' }, { label: '引き継ぎの全文', value: full }]);
    expect(body.from_task).toBe('J19d:901:1700000000');
    expect(body.deal_id).toBe('901');
    expect(String(body.posting_text)).not.toMatch(/900,000|合成の困りごと/);
  });
  it('渡せる欄が無い・見られないときは、欄を変えずにそう出す', async () => {
    open('?deal=901&from=J19d%3A901%3A1700000000', () => Promise.resolve(json({ key: 'J19d:901:1700000000', built_at: '', groups: groups(false) })));
    fireEvent.click(await screen.findByRole('button', READ));
    expect(await screen.findByText(/初稿に渡せる引き継ぎの欄がありません/)).toBeTruthy();
    expect(screen.getByRole<HTMLTextAreaElement>('textbox', { name: '顧客の求人票' }).value).toBe('');
  });
  it('引き継ぎから作った結果を開くと、検査の注意 (材料に無い言い切りなど) を画面に出す', async () => {
    const id = '00000000-0000-4000-8000-000000000002';
    const flagged = '「メリット」で「指定はありません」と言い切っていますが、材料に応募の条件がありません。確かめてください';
    const run = { id, stage: 'first', title: '合成の職種', created_by: '', created_at: '', updated_at: '', status: 'done', base_run_id: 'handover', error: '', deal_id: '901',
      result: { source_text: '職種：合成の職種', facts: fixtures.responses.extract.facts, facts_text: '', hrhacker: fixtures.responses.hrhacker, from_handover: true, handover_check: [flagged] } };
    vi.stubGlobal('fetch', vi.fn((url: string) => {
      if (url.includes('/api/nav')) return Promise.resolve(json({ consulting_tester: true }));
      if (url.includes(`/api/jobgen/auto/runs/${id}`)) return Promise.resolve(json({ status: 'ok', run }));
      return Promise.resolve(json({ status: 'ok', runs: [], deal: { name: '合成の案件' } }));
    }));
    window.history.replaceState(null, '', `/app/jobgen?deal=901&run=${id}`);
    render(<JobgenScreen />);
    expect(await screen.findByText(new RegExp(`引き継ぎから作った初稿です。確かめてください：${flagged}`))).toBeTruthy();
  });
  it('取り出せずに空にした欄も、元の文があれば枠と根拠を並べる。3 つとも空でも注意が見える', async () => {
    const warn = '商談メモの職種の欄から、職種名だけを取り出せませんでした。根拠を見て、職種名を入れてください。';
    const empty = [{ drafter: 'handover', label: '引き継ぎ', error: null, drafts: [
      { id: 'handover', body_text: full, fields: [] },
      { id: 'job_fields', body_text: '', warnings: ['初稿に渡すのは、求人に使う欄だけです。', warn], fields: [
        { label: '職種', current: null, proposed: null, source: '商談メモの「職種」「とにかく人が足りない！」から取り出せませんでした' },
        { label: '勤務地', current: null, proposed: null, source: '引き継ぎにありません' },
        { label: '募集の人数', current: null, proposed: null, source: '商談メモの「人数」「東京2名、大阪3名」から取り出せませんでした' },
        { label: '入社の希望の時期', current: null, proposed: null, source: '商談メモの「いつまでに採用したいか」「来年4月」から取り出せませんでした' },
      ] },
    ], hidden_drafts: 0, actions: [] }];
    open('?deal=901&from=J19d%3A901%3A1700000000', () => Promise.resolve(json({ key: 'J19d:901:1700000000', built_at: '', groups: empty })));
    fireEvent.click(await screen.findByRole('button', READ));
    for (const label of ['職種', '募集の人数', '入社の希望の時期']) {
      expect((await screen.findByRole<HTMLTextAreaElement>('textbox', { name: label })).value).toBe('');
    }
    expect(screen.getByText(/根拠：商談メモの「人数」「東京2名、大阪3名」から取り出せませんでした/)).toBeTruthy();
    expect(screen.getByText(warn)).toBeTruthy();
    expect(screen.queryByRole('textbox', { name: '勤務地' })).toBeNull();
    // 入れるまでは作れない。入れると作れる
    const make = screen.getByRole<HTMLButtonElement>('button', { name: 'この欄で初稿を作る' });
    expect(make.disabled).toBe(true);
    fireEvent.change(screen.getByRole('textbox', { name: '職種' }), { target: { value: '入れた職種' } });
    expect(make.disabled).toBe(false);
  });
  it('商談メモに欄が無いときも、注意を見せる', async () => {
    const none = [{ drafter: 'handover', label: '引き継ぎ', error: null, drafts: [
      { id: 'job_fields', body_text: '', warnings: ['商談メモに、求人に使う欄の記載がありません。'], fields: [
        { label: '職種', current: null, proposed: null, source: '商談メモの「職種」は空です' },
      ] },
    ], hidden_drafts: 0, actions: [] }];
    open('?deal=901&from=J19d%3A901%3A1700000000', () => Promise.resolve(json({ key: 'J19d:901:1700000000', built_at: '', groups: none })));
    fireEvent.click(await screen.findByRole('button', READ));
    expect(await screen.findByText('商談メモに、求人に使う欄の記載がありません。')).toBeTruthy();
    expect(screen.getByText(/初稿に渡せる引き継ぎの欄がありません/)).toBeTruthy();
    expect(screen.queryByRole('textbox', { name: '職種' })).toBeNull();
  });
  it('別の案件の行の番号は受けず、ボタンを出さない', async () => {
    open('?deal=901&from=J19d%3A902%3A1700000000', () => Promise.reject(new Error('呼ばない')));
    await screen.findByText('案件：合成の案件');
    expect(screen.queryByRole('button', READ)).toBeNull();
  });
});

