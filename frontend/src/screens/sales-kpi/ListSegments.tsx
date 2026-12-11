import { useCallback, useEffect, useRef, useState } from 'react';
import { apiGet } from '../../api/client';
import type { ListSegmentsResponse } from '../../generated/ListSegmentsResponse';
import type { ListSegmentPipeline } from '../../generated/ListSegmentPipeline';
import type { ListSegmentRow } from '../../generated/ListSegmentRow';
import '../crm/stage-breakdown.css';
import './list-segments.css';

const POLL_MS = 5_000;
type Tri = 'has' | 'none' | 'any';
const TRI: { v: Tri; label: string }[] = [{ v: 'has', label: 'あり' }, { v: 'none', label: 'なし' }, { v: 'any', label: '問わない' }];
/** 業種の選択: '' = すべて、'__none__' = 業種なし、それ以外 = その文字 */
const NO_INDUSTRY = '__none__';

export function segmentsPath(name: Tri, job: Tri, industry: string, fresh: boolean, source = ''): string {
  const p = new URLSearchParams();
  p.set('name', name);
  p.set('job', job);
  if (industry === NO_INDUSTRY) p.set('industry_none', '1');
  else if (industry !== '') p.set('industry', industry);
  if (source !== '') p.set('source', source);
  if (fresh) p.set('fresh', '1');
  return `/api/crm/call-queue/list-segments?${p.toString()}`;
}

const num = (n: number) => n.toLocaleString('ja-JP');
/** 呼び方は「リストの在庫」の表と同じ (大分 = bpo_リクロジ、リクロジ = アポ前) */
const pipeName = (p: { id: string; label: string }) => (p.id === '753186575' ? '大分' : p.id === 'default' ? 'リクロジ' : p.label);
const pct = (n: number, total: number) => (total > 0 ? `${((n / total) * 100).toFixed(1)}%` : '—');

type Load = { phase: 'loading'; read: number; expected: number } | { phase: 'error'; message: string } | { phase: 'done'; data: ListSegmentsResponse };

/** リストの消化 (営業KPI のタブ): 従業員数の帯 × 担当者名の有無などで、2 つのパイプラインの取引と未済の残りを数える */
export function ListSegmentsPanel() {
  const [name, setName] = useState<Tri>('has');
  const [job, setJob] = useState<Tri>('any');
  const [industry, setIndustry] = useState('');
  const [source, setSource] = useState('');
  const [pipe, setPipe] = useState(0);
  const [load, setLoad] = useState<Load>({ phase: 'loading', read: 0, expected: 0 });
  const [nonce, setNonce] = useState(0);
  const fresh = useRef(false);
  useEffect(() => {
    const ctl = new AbortController();
    let timer: number | undefined;
    const run = async (useFresh: boolean) => {
      const r = await apiGet<ListSegmentsResponse>(segmentsPath(name, job, industry, useFresh, source), { signal: ctl.signal, timeoutMs: 35_000 });
      if (ctl.signal.aborted) return;
      if (!r.ok) { setLoad({ phase: 'error', message: '読み込めませんでした。少し待ってから開き直してください。' }); return; }
      if (r.data.status === 'loading') {
        setLoad({ phase: 'loading', read: r.data.progress_read, expected: r.data.progress_expected });
        timer = window.setTimeout(() => { void run(false); }, POLL_MS);
        return;
      }
      if (r.data.status !== 'ready') { setLoad({ phase: 'error', message: r.data.message ?? '集計できませんでした。' }); return; }
      setLoad({ phase: 'done', data: r.data });
      // 裏で読み直している間は、終わるまで取り直す
      if (r.data.refreshing) timer = window.setTimeout(() => { void run(false); }, 30_000);
    };
    const useFresh = fresh.current;
    fresh.current = false;
    void run(useFresh);
    return () => { ctl.abort(); if (timer !== undefined) window.clearTimeout(timer); };
  }, [name, job, industry, source, nonce]);

  const refresh = useCallback(() => { fresh.current = true; setNonce(n => n + 1); }, []);
  const data = load.phase === 'done' ? load.data : null;

  return <div className="ls-panel" aria-label="リストの消化">
    <div className="ls-filters">
      <TriPick label="担当者名" value={name} onChange={setName} />
      <TriPick label="募集職種" value={job} onChange={setJob} />
      <label className="ls-industry">業種 <select value={industry} onChange={e => { setIndustry(e.target.value); }}>
        <option value="">すべて</option>
        {data?.industries.map(i => <option key={i.value === '' ? NO_INDUSTRY : i.value} value={i.value === '' ? NO_INDUSTRY : i.value}>
          {i.value === '' ? '業種なし' : i.value}（{num(i.count)}）</option>)}
        {industry !== '' && !data?.industries.some(i => (i.value === '' ? NO_INDUSTRY : i.value) === industry) && <option value={industry}>{industry === NO_INDUSTRY ? '業種なし' : industry}</option>}
      </select></label>
      <label className="ls-industry">取り込み <select value={source} onChange={e => { setSource(e.target.value); }}>
        <option value="">すべて</option>
        {data?.sources.map(x => <option key={x.value} value={x.value}>{x.label}（{num(x.count)}）</option>)}
        {source !== '' && !data?.sources.some(x => x.value === source) && <option value={source}>{source}</option>}
      </select></label>
      <button type="button" className="ls-refresh" onClick={refresh} disabled={load.phase !== 'done' || data?.refreshing === true}>最新にする</button>
    </div>
    {load.phase === 'loading' && <p role="status" className="sb-status">HubSpot から取引を読み込んでいます…
      {load.expected > 0 && `（${num(load.read)} / 約 ${num(load.expected)} 件）`}<br />アプリの再起動後、最初に開いたときは10分ほどかかります。ほかのタブに移っても読み込みは続きます。</p>}
    {load.phase === 'error' && <p role="alert" className="sb-status sb-error">{load.message}</p>}
    {data && <Body data={data} pipe={Math.min(pipe, data.pipelines.length - 1)} setPipe={setPipe} />}
  </div>;
}

function TriPick({ label, value, onChange }: { label: string; value: Tri; onChange: (v: Tri) => void }) {
  return <fieldset className="ls-tri"><legend>{label}</legend>
    {TRI.map(t => <label key={t.v}><input type="radio" checked={value === t.v} onChange={() => { onChange(t.v); }} />{t.label}</label>)}
  </fieldset>;
}

function Body({ data, pipe, setPipe }: { data: ListSegmentsResponse; pipe: number; setPipe: (i: number) => void }) {
  const p = data.pipelines[pipe];
  if (!p) return null;
  return <div className="sb-body">
    <section className="ls-focus" aria-label="30〜299名">
      {data.pipelines.map(x => <FocusCard key={x.id} p={x} />)}
    </section>
    <div className="ls-tabs" role="tablist">
      {data.pipelines.map((x, i) => <button key={x.id} type="button" role="tab" aria-selected={i === pipe} className={i === pipe ? 'is-on' : undefined} onClick={() => { setPipe(i); }}>{pipeName(x)}</button>)}
    </div>
    <SegmentTable p={p} />
    <p className="sb-notes">{data.built_at ? `${new Date(data.built_at).toLocaleString('ja-JP', { timeZone: 'Asia/Tokyo' })} 時点の数です。` : ''}
      {data.refreshing ? 'いま数え直しています。' : ''}{data.message ?? ''}</p>
  </div>;
}

function FocusCard({ p }: { p: ListSegmentPipeline }) {
  const f = p.focus;
  return <div className="sb-summary ls-card">
    <div className="sb-big"><span className="sb-big-label">{pipeName(p)}（30〜299名）</span>
      <strong>{num(f.total)}<small>件</small></strong>
      <span className="sb-big-sub">うち未済 {num(f.unconsumed)}件・消化 {pct(f.total - f.unconsumed, f.total)}</span></div>
  </div>;
}

function SegmentTable({ p }: { p: ListSegmentPipeline }) {
  // 合計で 1 件以上いるステージだけ列にする (未済を先に)
  const cols = p.stages.map((s, i) => ({ s, i })).filter(({ i }) => (p.all.by_stage[i] ?? 0) > 0);
  // 未済のステージが 1 つだけなら「未済」の列と同じ数になるので、ステージの列には出さない
  const un = cols.filter(c => c.s.unconsumed);
  const ordered = [...(un.length > 1 ? un : []), ...cols.filter(c => !c.s.unconsumed)];
  const row = (r: ListSegmentRow, cls?: string) => <tr key={r.key} className={cls}>
    <th scope="row">{r.label}</th>
    <td className="ls-n">{num(r.total)}</td>
    <td className="ls-n sb-un">{num(r.unconsumed)}</td>
    <td className="ls-n">{pct(r.total - r.unconsumed, r.total)}</td>
    {ordered.map(({ i, s }) => <td key={s.id || 'other'} className={s.unconsumed ? 'sb-un' : undefined}>{num(r.by_stage[i] ?? 0)}</td>)}
  </tr>;
  return <div className="sb-trend-scroll ls-scroll">
    <table className="sb-trend ls-table">
      <thead><tr><th scope="col">企業人数</th><th scope="col">リスト数</th><th scope="col" className="sb-un">{un.length > 1 ? '未済（計）' : '未済'}</th><th scope="col">消化</th>
        {ordered.map(({ s }) => <th key={s.id || 'other'} scope="col" className={s.unconsumed ? 'sb-un' : undefined}>{s.label}</th>)}</tr></thead>
      <tbody>
        {row(p.focus, 'ls-focus-row')}
        {p.rows.map(r => row(r, r.key === 'lt10' || r.key === 'none' ? 'ls-muted' : undefined))}
        {row(p.all, 'ls-all-row')}
      </tbody>
    </table>
  </div>;
}
