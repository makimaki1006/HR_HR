// トークの振り返り: リストの架電状況。
// 取引の項目で絞ったリストのうち、直近 N 日に Zoom で発信した取引がどれだけあるか (ステージの未済とは別) を見る。
// データ: /api/crm/talk-review/list-coverage (直近 90 日の発信を取引に結び付けたもの)。
import { useEffect, useMemo, useState } from 'react';
import { apiGet } from '../../api/client';
import { EChart } from '../../components/EChart';
import type { ListCoverageDefs } from '../../generated/ListCoverageDefs';
import type { ListCoverageProp } from '../../generated/ListCoverageProp';
import type { ListCoverageResponse } from '../../generated/ListCoverageResponse';
import type { ListCoverageValues } from '../../generated/ListCoverageValues';

type PropDef = ListCoverageProp;
type Defs = ListCoverageDefs;
type Cov = ListCoverageResponse;
const API = '/api/crm/talk-review/list-coverage';
interface Cond { prop: string; op: string; values: string[]; lo: string; hi: string }

const C = { main: '#60a5fa', text: '#cbd5e1', sub: '#94a3b8', line: '#334155', none: '#475569' };
const AXIS = { axisLabel: { color: C.sub, fontSize: 11 }, axisLine: { lineStyle: { color: C.line } }, splitLine: { lineStyle: { color: '#1e293b' } } };
const TOOLTIP = { trigger: 'axis' as const, backgroundColor: '#0f172a', borderColor: '#475569', textStyle: { color: '#e2e8f0' } };
const fmtN = (v: number) => v.toLocaleString('ja-JP');
const pctOf = (n: number, d: number) => (d > 0 ? `${((n / d) * 100).toFixed(1)}%` : '-');

function opsFor(p: PropDef): [string, string][] {
  if (p.property_type === 'enumeration' || p.property_type === 'bool') return [['in', 'いずれか'], ['has', '値あり'], ['not_has', '値なし']];
  if (p.property_type === 'number' || p.property_type === 'date' || p.property_type === 'datetime') return [['between', '範囲'], ['has', '値あり'], ['not_has', '値なし']];
  return [['eq', 'と同じ'], ['has', '値あり'], ['not_has', '値なし']];
}

function query(pls: string[], c: Cond | null): string {
  const q = new URLSearchParams({ pipelines: pls.join(',') });
  if (c !== null) {
    q.set('prop', c.prop); q.set('op', c.op);
    if (c.op === 'in' || c.op === 'eq') q.set('values', c.values.join('\n'));
    if (c.op === 'between') { q.set('lo', c.lo); q.set('hi', c.hi); }
  }
  return q.toString();
}

function condReady(c: Cond | null): boolean {
  if (c === null) return true;
  if (c.op === 'in' || c.op === 'eq') return c.values.some(v => v.trim() !== '');
  if (c.op === 'between') return c.lo !== '' || c.hi !== '';
  return true;
}

export function TalkListCoverage() {
  const [defs, setDefs] = useState<Defs | null>(null);
  const [defsErr, setDefsErr] = useState(false);
  const [pls, setPls] = useState<string[]>([]);
  const [search, setSearch] = useState('');
  const [cond, setCond] = useState<Cond | null>(null);
  const [applied, setApplied] = useState<string | null>(null);
  const [cov, setCov] = useState<Cov | null>(null);
  const [err, setErr] = useState('');
  const [tick, setTick] = useState(0);
  const [topsAt, setTops] = useState<{ key: string; values: [string, number][] }>({ key: '', values: [] });

  useEffect(() => {
    const ctl = new AbortController();
    void apiGet<Defs>(`${API}/props`, { signal: ctl.signal, timeoutMs: 60_000 }).then(r => {
      if (ctl.signal.aborted) return;
      if (r.ok) { setDefs(r.data); setPls(r.data.pipelines.map(p => p.id)); setApplied(query(r.data.pipelines.map(p => p.id), null)); } else setDefsErr(true);
    });
    return () => { ctl.abort(); };
  }, []);

  useEffect(() => {
    if (applied === null) return;
    const ctl = new AbortController();
    void apiGet<Cov>(`${API}?${applied}`, { signal: ctl.signal, timeoutMs: 120_000 }).then(r => {
      if (ctl.signal.aborted) return;
      if (!r.ok) { setErr('リストの架電状況を読めませんでした。少し待ってから開き直してください。'); setCov(null); return; }
      setErr(''); setCov(r.data);
      if (r.data.status === 'loading') setTimeout(() => { setTick(t => t + 1); }, 3000);
    });
    return () => { ctl.abort(); };
  }, [applied, tick]);

  const prop = useMemo(() => defs?.props.find(p => p.name === cond?.prop) ?? null, [defs, cond]);
  const topKey = prop !== null && prop.property_type === 'string' ? `${prop.name}|${pls.join(',')}` : '';
  useEffect(() => {
    if (topKey === '') return;
    const [name, ps] = topKey.split('|');
    const ctl = new AbortController();
    void apiGet<ListCoverageValues>(`${API}/values?prop=${encodeURIComponent(name ?? '')}&pipelines=${ps ?? ''}`, { signal: ctl.signal, timeoutMs: 60_000 }).then(r => {
      if (!ctl.signal.aborted && r.ok) setTops({ key: topKey, values: r.data.values });
    });
    return () => { ctl.abort(); };
  }, [topKey]);
  const tops = topsAt.key === topKey ? topsAt.values : [];
  const hits = useMemo(() => {
    if (defs === null || search.trim() === '') return [];
    const s = search.trim().toLowerCase();
    return defs.props.filter(p => p.label.toLowerCase().includes(s) || p.name.includes(s)).slice(0, 12);
  }, [defs, search]);

  if (defsErr) return <p className="w8-alert w8-alert-red">項目の一覧を読めませんでした。少し待ってから開き直してください。</p>;
  if (defs === null) return <p className="w8-subtle">項目の一覧を読み込んでいます…</p>;

  const pick = (p: PropDef) => {
    const op = opsFor(p)[0]?.[0] ?? 'has';
    setCond({ prop: p.name, op, values: [], lo: '', hi: '' }); setSearch('');
  };
  const optionLabel = (v: string) => prop?.options.find(o => o.value === v)?.label ?? v;
  const condText = (c: Cond | null): string => {
    if (c === null || prop === null) return '条件なし';
    const op = opsFor(prop).find(o => o[0] === c.op)?.[1] ?? '';
    if (c.op === 'in') return `${prop.label}：${c.values.map(optionLabel).join('、')} のいずれか`;
    if (c.op === 'eq') return `${prop.label}：${c.values.map(v => `「${v}」`).join('、')}${c.values.length > 1 ? ' のいずれか' : ''}`;
    if (c.op === 'between') return `${prop.label}：${c.lo || '…'} 〜 ${c.hi || '…'}`;
    return `${prop.label}：${op}`;
  };

  return (
    <div className="talk-viz">
      <section className="w8-card talk-viz-card">
        <h3 className="w8-section-title">リストの架電状況</h3>
        <p className="talk-viz-says">取引の項目でリストを絞り、そのうち直近に Zoom で発信した取引がどれだけあるかを見ます。ステージ（未済かどうか）は見ません。</p>
        <div className="lc-form">
          <div className="lc-row">
            <span className="w8-label">パイプライン</span>
            {defs.pipelines.map(p => (
              <label key={p.id} className="lc-check">
                <input type="checkbox" checked={pls.includes(p.id)} onChange={e => { setPls(e.target.checked ? [...pls, p.id] : pls.filter(x => x !== p.id)); }} />
                {p.label}
              </label>
            ))}
          </div>
          <div className="lc-row">
            <span className="w8-label">項目</span>
            {prop === null ? (
              <div className="lc-search">
                <input className="lc-input" placeholder="項目名で探す（例: 業種、取り込み、従業員数）" value={search} onChange={e => { setSearch(e.target.value); }} />
                {hits.length > 0 && (
                  <ul className="lc-hits">
                    {hits.map(p => <li key={p.name}><button type="button" onClick={() => { pick(p); }}>{p.label}</button></li>)}
                  </ul>
                )}
              </div>
            ) : (
              <>
                <strong>{prop.label}</strong>
                <select className="lc-input lc-op" value={cond?.op} onChange={e => { if (cond) setCond({ ...cond, op: e.target.value }); }}>
                  {opsFor(prop).map(([v, l]) => <option key={v} value={v}>{l}</option>)}
                </select>
                <button type="button" className="w8-link" onClick={() => { setCond(null); }}>項目を外す</button>
              </>
            )}
          </div>
          {cond !== null && prop !== null && cond.op === 'in' && (
            <div className="lc-row lc-values">
              {(prop.property_type === 'bool' ? [{ value: 'true', label: 'はい' }, { value: 'false', label: 'いいえ' }] : prop.options).map(o => (
                <label key={o.value} className="lc-check">
                  <input type="checkbox" checked={cond.values.includes(o.value)} onChange={e => { setCond({ ...cond, values: e.target.checked ? [...cond.values, o.value] : cond.values.filter(x => x !== o.value) }); }} />
                  {o.label}
                </label>
              ))}
            </div>
          )}
          {cond !== null && prop !== null && cond.op === 'eq' && (
            <>
              <div className="lc-row">
                <input className="lc-input" placeholder="値を入れて Enter（そのまま一致。複数選ぶといずれか）" value={search} onChange={e => { setSearch(e.target.value); }}
                  onKeyDown={e => { const v = search.trim(); if (e.key === 'Enter' && v !== '' && !cond.values.includes(v)) { setCond({ ...cond, values: [...cond.values, v] }); setSearch(''); } }} />
                {cond.values.map(v => (
                  <button key={v} type="button" className="w8-pill w8-pill-active" onClick={() => { setCond({ ...cond, values: cond.values.filter(x => x !== v) }); }}>{v} ×</button>
                ))}
              </div>
              {tops.length > 0 && (
                <div className="lc-row lc-values">
                  <span className="w8-subtle">よくある値（最近更新された1,000件から）:</span>
                  {tops.map(([v, n]) => (
                    <label key={v} className="lc-check">
                      <input type="checkbox" checked={cond.values.includes(v)} onChange={e => { setCond({ ...cond, values: e.target.checked ? [...cond.values, v] : cond.values.filter(x => x !== v) }); }} />
                      {v}<span className="w8-subtle">（{n}）</span>
                    </label>
                  ))}
                </div>
              )}
            </>
          )}
          {cond !== null && prop !== null && cond.op === 'between' && (
            <div className="lc-row">
              <input className="lc-input lc-num" type={prop.property_type === 'number' ? 'number' : 'date'} value={cond.lo} onChange={e => { setCond({ ...cond, lo: e.target.value }); }} />
              <span>〜</span>
              <input className="lc-input lc-num" type={prop.property_type === 'number' ? 'number' : 'date'} value={cond.hi} onChange={e => { setCond({ ...cond, hi: e.target.value }); }} />
            </div>
          )}
          <div className="lc-row">
            <button type="button" className="w8-button" disabled={pls.length === 0 || !condReady(cond)} onClick={() => { setApplied(query(pls, cond)); setCov(null); }}>この条件で見る</button>
            <span className="w8-subtle">{condText(cond)}</span>
          </div>
        </div>
      </section>
      {err !== '' && <p className="w8-alert w8-alert-red">{err}</p>}
      {cov === null && err === '' && <p className="w8-subtle">数えています…</p>}
      {cov?.status === 'loading' && (cov.progress_step === 'calls'
        ? <p className="w8-subtle" role="status">直近 90 日の発信を HubSpot から読んでいます（{fmtN(cov.progress_done)} / {fmtN(cov.progress_total)} 日）。サーバーの再起動のあと初めて開いたときだけ時間がかかります（40 分ほど）。</p>
        : <p className="w8-subtle" role="status">条件に合う取引を読んでいます（{fmtN(cov.progress_done)} / {fmtN(cov.progress_total)} 件）。初めての条件だけ時間がかかります（1万件で約1分）。</p>)}
      {cov?.status === 'ready' && <Result cov={cov} />}
    </div>
  );
}

function Result({ cov }: { cov: Cov }) {
  const at = (d: number) => cov.curve[Math.min(d, cov.curve.length) - 1] ?? 0;
  const k7 = at(7), k30 = at(30), k90 = at(90);
  const never = Math.max(cov.total - k90, 0);
  const curve = {
    tooltip: { ...TOOLTIP, formatter: (ps: { dataIndex: number }[]) => { const i = ps[0]?.dataIndex ?? 0; const n = cov.curve[i] ?? 0; return `直近 ${String(i + 1)} 日に発信した取引: ${fmtN(n)}（${pctOf(n, cov.total)}）`; } },
    grid: { left: 50, right: 24, top: 24, bottom: 36 },
    xAxis: { type: 'category', data: cov.curve.map((_, i) => `${String(i + 1)}日`), name: '直近', nameLocation: 'end' as const, nameTextStyle: { color: C.sub }, ...AXIS },
    yAxis: { type: 'value', max: 100, ...AXIS, axisLabel: { ...AXIS.axisLabel, formatter: '{value}%' } },
    series: [{ type: 'line', showSymbol: false, lineStyle: { color: C.main, width: 3 }, areaStyle: { color: 'rgba(96,165,250,0.15)' }, data: cov.curve.map(n => (cov.total > 0 ? Math.round((n / cov.total) * 1000) / 10 : 0)) }],
  };
  const t30 = cov.times_30;
  const zero30 = Math.max(cov.total - t30.reduce((a, b) => a + b, 0), 0);
  const times = {
    tooltip: { ...TOOLTIP, trigger: 'item' as const },
    grid: { left: 110, right: 40, top: 10, bottom: 24 },
    xAxis: { type: 'value', ...AXIS },
    yAxis: { type: 'category', inverse: true, data: ['発信なし', '1回', '2回', '3回', '4回以上'], ...AXIS },
    series: [{ type: 'bar', label: { show: true, position: 'right', color: C.text, formatter: (p: { value: number }) => `${fmtN(p.value)}（${pctOf(p.value, cov.total)}）` },
      data: [zero30, ...t30].map((v, i) => ({ value: v, itemStyle: { color: i === 0 ? C.none : C.main } })) }],
  };
  return (
    <>
      <div className="w8-kpis talk-viz-kpis">
        <div className="w8-kpi"><div className="w8-kpi-title">リストの取引</div><div className="w8-kpi-value">{fmtN(cov.total)}</div></div>
        <div className="w8-kpi"><div className="w8-kpi-title">直近7日に発信</div><div className="w8-kpi-value">{pctOf(k7, cov.total)}</div><div className="w8-subtle">{fmtN(k7)} 件</div></div>
        <div className="w8-kpi"><div className="w8-kpi-title">直近30日に発信</div><div className="w8-kpi-value">{pctOf(k30, cov.total)}</div><div className="w8-subtle">{fmtN(k30)} 件</div></div>
        <div className="w8-kpi"><div className="w8-kpi-title">直近90日に発信</div><div className="w8-kpi-value">{pctOf(k90, cov.total)}</div><div className="w8-subtle">{fmtN(k90)} 件</div></div>
      </div>
      <section className="w8-card talk-viz-card">
        <h3 className="w8-section-title">直近何日までに発信した取引の割合</h3>
        <p className="talk-viz-says">
          リスト {fmtN(cov.total)} 件のうち、直近30日に発信したのは {fmtN(k30)} 件（{pctOf(k30, cov.total)}）。90日さかのぼっても発信していない取引が {fmtN(never)} 件（{pctOf(never, cov.total)}）あります。
        </p>
        <EChart testId="lc-curve" option={curve} height={280} />
      </section>
      <section className="w8-card talk-viz-card">
        <h3 className="w8-section-title">直近30日の発信回数ごとの取引</h3>
        <p className="talk-viz-says">直近30日の発信は {fmtN(cov.calls_30)} 本。発信した取引 {fmtN(k30)} 件で、1件あたり {k30 > 0 ? (cov.calls_30 / k30).toFixed(1) : '-'} 回です。</p>
        <EChart testId="lc-times" option={times} height={220} />
      </section>
      <details className="talk-howto">
        <summary>数え方</summary>
        <ul>
          <li>発信: HubSpot に Zoom の連携で記録された発信（{cov.from} 〜 {cov.to}、{fmtN(cov.calls_read)} 本、{cov.built_at === '' ? '' : new Date(cov.built_at).toLocaleString('ja-JP', { timeZone: 'Asia/Tokyo' })} に今日の分を読み直し）。</li>
          <li>発信と取引の結び付け: 発信に付いた取引と、発信に付いた担当者（コンタクト）の取引。担当者が同じパイプラインに別の取引を持つと、その取引も発信ありになるため、少し多めに出ます。</li>
          <li>リストの取引と項目の値は今の値です。発信のあとにパイプラインや項目が変わった取引は、今の値で数えます。</li>
          <li>つながらなかった発信も含みます。ステージ（未済かどうか）は見ません。</li>
        </ul>
      </details>
    </>
  );
}
