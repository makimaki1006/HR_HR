import { useCallback, useEffect, useRef, useState } from 'react';
import { apiGet } from '../../api/client';
import type { ListSegmentsResponse } from '../../generated/ListSegmentsResponse';
import type { ListSegmentPipeline } from '../../generated/ListSegmentPipeline';
import type { ListSegmentRow } from '../../generated/ListSegmentRow';
import './stage-breakdown.css';
import './list-segments.css';

const POLL_MS = 5_000;
type Tri = 'has' | 'none' | 'any';
const TRI: { v: Tri; label: string }[] = [{ v: 'has', label: 'あり' }, { v: 'none', label: 'なし' }, { v: 'any', label: '問わない' }];
/** 業種の選択: '' = すべて、'\u0000' = 業種なし、それ以外 = その文字 */
const NO_INDUSTRY = '\u0000';

export function segmentsPath(name: Tri, job: Tri, industry: string, fresh: boolean): string {
  const p = new URLSearchParams();
  p.set('name', name);
  p.set('job', job);
  if (industry === NO_INDUSTRY) p.set('industry_none', '1');
  else if (industry !== '') p.set('industry', industry);
  if (fresh) p.set('fresh', '1');
  return `/api/crm/call-queue/list-segments?${p.toString()}`;
}

const num = (n: number) => n.toLocaleString('ja-JP');
const pct = (n: number, total: number) => (total > 0 ? `${((n / total) * 100).toFixed(1)}%` : '—');

type Load = { phase: 'loading'; read: number; expected: number } | { phase: 'error'; message: string } | { phase: 'done'; data: ListSegmentsResponse };

/** リストの母数: 従業員数の帯 × 担当者名の有無などで、2 つのパイプラインの取引を数える */
export function ListSegmentsDialog({ onClose }: { onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  const [name, setName] = useState<Tri>('has');
  const [job, setJob] = useState<Tri>('any');
  const [industry, setIndustry] = useState('');
  const [pipe, setPipe] = useState(0);
  const [load, setLoad] = useState<Load>({ phase: 'loading', read: 0, expected: 0 });
  const [nonce, setNonce] = useState(0);
  const fresh = useRef(false);
  useEffect(() => { const d = ref.current; d?.showModal(); return () => { d?.close(); }; }, []);

  useEffect(() => {
    const ctl = new AbortController();
    let timer: number | undefined;
    const run = async (useFresh: boolean) => {
      const r = await apiGet<ListSegmentsResponse>(segmentsPath(name, job, industry, useFresh), { signal: ctl.signal, timeoutMs: 35_000 });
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
  }, [name, job, industry, nonce]);

  const refresh = useCallback(() => { fresh.current = true; setNonce(n => n + 1); }, []);
  const data = load.phase === 'done' ? load.data : null;

  return <dialog ref={ref} className="sb-dialog ls-dialog" aria-label="リストの母数" onCancel={e => { e.preventDefault(); onClose(); }}>
    <div className="sb-head">
      <h2>リストの母数</h2>
      <div className="sb-head-actions">
        <button type="button" className="cq-btn" onClick={refresh} disabled={load.phase !== 'done' || data?.refreshing === true}>最新にする</button>
        <button type="button" className="cq-btn" onClick={onClose}>閉じる</button>
      </div>
    </div>
    <div className="ls-filters">
      <TriPick label="担当者名" value={name} onChange={setName} />
      <TriPick label="募集職種" value={job} onChange={setJob} />
      <label className="ls-industry">業種 <select value={industry} onChange={e => { setIndustry(e.target.value); }}>
        <option value="">すべて</option>
        {data?.industries.map(i => <option key={i.value === '' ? NO_INDUSTRY : i.value} value={i.value === '' ? NO_INDUSTRY : i.value}>
          {i.value === '' ? '業種なし' : i.value}（{num(i.count)}）</option>)}
        {industry !== '' && !data?.industries.some(i => (i.value === '' ? NO_INDUSTRY : i.value) === industry) && <option value={industry}>{industry === NO_INDUSTRY ? '業種なし' : industry}</option>}
      </select></label>
    </div>
    {load.phase === 'loading' && <p role="status" className="sb-status">HubSpot から取引を読んでいます…
      {load.expected > 0 && `（${num(load.read)} / 約 ${num(load.expected)} 件）`}<br />初めて開いたときは 10 分ほどかかります。閉じても読み込みは続きます。</p>}
    {load.phase === 'error' && <p role="alert" className="sb-status sb-error">{load.message}</p>}
    {data && <Body data={data} pipe={Math.min(pipe, data.pipelines.length - 1)} setPipe={setPipe} />}
  </dialog>;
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
      {data.pipelines.map((x, i) => <button key={x.id} type="button" role="tab" aria-selected={i === pipe} className={i === pipe ? 'is-on' : undefined} onClick={() => { setPipe(i); }}>{x.label}</button>)}
    </div>
    <SegmentTable p={p} />
    <details className="sb-notes"><summary>数え方</summary><ul>
      <li>担当者名あり: 「担当者名」に値があり、「不明」「担当者」「採用担当」を含まない取引。</li>
      <li>募集職種あり: 「募集職種（リストデータ）」に文字がある取引（暫定）。</li>
      <li>業種: 「業種_大分類」の文字をそのまま数えています（「製造」と「製造業」は別の行）。</li>
      <li>従業員数: 「企業全体人数（従業員数）」。未済: 表示名に「未済」を含むステージ。消化 = 未済にいない割合。</li>
      <li>{data.built_at ? `${new Date(data.built_at).toLocaleString('ja-JP', { timeZone: 'Asia/Tokyo' })} 時点の集計です（1 時間おきに読み直します）。` : ''}
        {data.refreshing ? ' いま読み直しています。' : ''}{data.message ?? ''}</li>
    </ul></details>
  </div>;
}

function FocusCard({ p }: { p: ListSegmentPipeline }) {
  const f = p.focus;
  return <div className="sb-summary ls-card">
    <div className="sb-big"><span className="sb-big-label">{p.label} ・ 30〜299名</span>
      <strong>{num(f.total)}<small> 件</small></strong>
      <span className="sb-big-sub">未済 {num(f.unconsumed)} 件・消化 {pct(f.total - f.unconsumed, f.total)}</span></div>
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
      <thead><tr><th scope="col">従業員数</th><th scope="col">母数</th><th scope="col" className="sb-un">{un.length > 1 ? '未済（計）' : '未済'}</th><th scope="col">消化</th>
        {ordered.map(({ s }) => <th key={s.id || 'other'} scope="col" className={s.unconsumed ? 'sb-un' : undefined}>{s.label}</th>)}</tr></thead>
      <tbody>
        {row(p.focus, 'ls-focus-row')}
        {p.rows.map(r => row(r, r.key === 'lt10' || r.key === 'none' ? 'ls-muted' : undefined))}
        {row(p.all, 'ls-all-row')}
      </tbody>
    </table>
  </div>;
}
