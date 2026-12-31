// トークの振り返りのグラフ。人を開いたときの「その人の集計」と、全員の表の上の「チームの散らばり」。
// データは既存の API だけを使う: summary (期間・日ごと) と calls (その人の電話)。
import { useEffect, useState, type ReactNode } from 'react';
import { apiGet } from '../../api/client';
import { EChart } from '../../components/EChart';
import type { TalkCallsResponse } from '../../generated/TalkCallsResponse';
import type { TalkPersonRow } from '../../generated/TalkPersonRow';
import type { TalkSummaryResponse } from '../../generated/TalkSummaryResponse';
import { sumRows } from './talkCompare';
import { CV, PEERS } from './talkColors';
import { addDays, donePct, fmtPct, isHearing } from './talkModel';
import { GroupRadars } from './TalkPeerScores';

const C = {
  me: CV.blue,
  team: CV.grey,
  apo: '#e5e7eb',
  date: CV.green,
  bad: CV.bad,
  text: '#cbd5e1',
  sub: '#94a3b8',
  line: '#334155',
};
const AXIS = {
  axisLabel: { color: C.sub, fontSize: 11 },
  axisLine: { lineStyle: { color: C.line } },
  splitLine: { lineStyle: { color: '#1e293b' } },
};
const LEGEND = { textStyle: { color: C.text }, top: 0 };
const TOOLTIP = { trigger: 'axis' as const, backgroundColor: '#0f172a', borderColor: '#475569', textStyle: { color: '#e2e8f0' } };

/** 項目名をかぎかっこで囲む (もともと「…」で始まる名前は二重にしない) */
function q(t: string): string {
  return t.startsWith('「') ? t : `「${t}」`;
}

function md(ymd: string): string {
  return `${String(Number(ymd.slice(5, 7)))}/${String(Number(ymd.slice(8, 10)))}`;
}

/** from〜to の日付 (最大 31 日) */
function daysOf(from: string, to: string): string[] {
  const out: string[] = [];
  for (let d = from; d <= to && out.length < 31; d = addDays(d, 1)) out.push(d);
  return out;
}

function round1(v: number | null): number | null {
  return v === null ? null : Math.round(v * 10) / 10;
}

/** 複数の GET をまとめて読む。全部そろうまで null */
// eslint-disable-next-line @typescript-eslint/no-unnecessary-type-parameters -- 呼び出し側が応答の型を決める
function useMany<T>(paths: string[]): { data: (T | null)[] | null; failed: boolean } {
  const key = paths.join('\n');
  const [res, setRes] = useState<{ key: string; data: (T | null)[]; failed: boolean } | null>(null);
  useEffect(() => {
    const ctl = new AbortController();
    void Promise.all(paths.map(p => apiGet<T>(p, { signal: ctl.signal, timeoutMs: 30_000 }))).then(rs => {
      if (ctl.signal.aborted) return;
      setRes({ key, data: rs.map(r => (r.ok ? r.data : null)), failed: rs.some(r => !r.ok) });
    });
    return () => { ctl.abort(); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  return res !== null && res.key === key ? { data: res.data, failed: res.failed } : { data: null, failed: false };
}

function Section({ title, says, children }: { title: string; says: ReactNode; children: ReactNode }) {
  return (
    <section className="w8-card talk-viz-card">
      <h3 className="w8-section-title">{title}</h3>
      <p className="talk-viz-says">{says}</p>
      {children}
    </section>
  );
}

function Kpi({ title, me, team, teamLabel, unit, higherIsGood = true, digits = 1, others = [] }: { title: string; me: number | null; team: number | null; teamLabel: string | null; unit: string; higherIsGood?: boolean; digits?: number; others?: { name: string; mark: string; color: string; v: number | null }[] }) {
  const fmt = (v: number | null) => (v === null ? '-' : unit === '%' ? fmtPct(v, digits) : v.toLocaleString('ja-JP'));
  let cls = '';
  if (teamLabel !== null && me !== null && team !== null && me !== team) cls = (me > team) === higherIsGood ? 'talk-diff-good' : 'talk-diff-bad';
  return (
    <div className="w8-kpi">
      <div className="w8-kpi-title">{title}</div>
      <div className={`w8-kpi-value ${cls}`}>{fmt(me)}{cls === '' ? '' : cls === 'talk-diff-good' ? ' ▲' : ' ▼'}</div>
      {teamLabel !== null && <div className="talk-small">{teamLabel} {fmt(team)}</div>}
      {others.map(o => <div key={o.name} className="talk-small"><span style={{ color: o.color }}>{o.mark}</span> {o.name} {fmt(o.v)}</div>)}
    </div>
  );
}

/** グラフで見る対象 (1 人・選んだ人・チーム・表の全員) と、比べる相手 */
export interface InsightTarget {
  /** 対象の名前 (凡例・文に出す。例「この人」「選んだ人」「BPO_リクロジ」) */
  label: string;
  /** 対象の人。null = 表の全員 */
  members: string[] | null;
  /** 比べる相手の名前。null = 比べない */
  vsLabel: string | null;
  /** 比べる相手の行 (その日・その期間の summary から作る) */
  vs: (s: TalkSummaryResponse) => TalkPersonRow | null;
}

function subjectRow(s: TalkSummaryResponse | null, t: InsightTarget): TalkPersonRow | null {
  if (s === null) return null;
  if (t.members === null) return s.total;
  const set = new Set(t.members);
  const rows = s.people.filter(p => p.owner_id !== null && set.has(p.owner_id));
  if (rows.length === 0) return null;
  return rows.length === 1 ? (rows[0] ?? null) : sumRows(rows, s.checks, t.label);
}
function activeN(s: TalkSummaryResponse, members: string[] | null): number {
  const set = members === null ? null : new Set(members);
  return Math.max(1, s.people.filter(p => (set === null || (p.owner_id !== null && set.has(p.owner_id))) && (p.outbound ?? 0) > 0).length);
}

// ------------------------------------------------------------ 人を開いたとき

export type InsightShow = 'kpi' | 'daily' | 'items' | 'calls' | 'all';

/** 足した人 (色と点の形は足した順) */
interface Peer { id: string; color: string; symbol: string; mark: string }
const PEER_MARKS = ['▲', '◆', '■', '●'];
function toPeers(ids: string[]): Peer[] {
  return ids.map((id, i) => ({ id, color: PEERS[i % PEERS.length]?.color ?? CV.orange, symbol: PEERS[i % PEERS.length]?.symbol ?? 'triangle', mark: PEER_MARKS[i % PEER_MARKS.length] ?? '▲' }));
}
function peerRow(s: TalkSummaryResponse | null, id: string): TalkPersonRow | null {
  return s?.people.find(p => p.owner_id === id) ?? null;
}

export function TalkPersonInsight({ calls, from, to, show = 'all', peers = [] }: { calls: TalkCallsResponse; from: string; to: string; show?: InsightShow; peers?: string[] }) {
  const days = daysOf(from, to);
  const { data } = useMany<TalkSummaryResponse>([`/api/crm/talk-review/summary?from=${from}&to=${to}`]);
  const period = data?.[0] ?? null;
  if (data === null) return <p className="w8-subtle" role="status">グラフを読み込み中…</p>;
  if (period === null) return <p className="w8-subtle">グラフ用の集計を読めませんでした。</p>;
  const me = period.people.find(p => p.owner_id === calls.owner_id) ?? null;
  const teamName = me?.team ?? null;
  const target: InsightTarget = {
    label: 'この人', members: [calls.owner_id], vsLabel: 'チーム',
    vs: s => (teamName === null ? s.total : (s.team_totals.find(t => t.team === teamName) ?? s.total)),
  };
  const vsMembers = period.people.filter(p => teamName === null || p.team === teamName).map(p => p.owner_id).filter((x): x is string => x !== null);
  return <InsightBody target={target} vsMembers={vsMembers} from={from} to={to} days={days} calls={[calls]} show={show} peers={toPeers(peers)} />;
}

// ------------------------------------------------------------ 選んだ人・チームで見るとき

export function TalkGroupInsight({ data, selected, from, to }: { data: TalkSummaryResponse; selected: string[]; from: string; to: string }) {
  const teams = data.team_totals.map(t => t.team).filter((t): t is string => t !== null && t !== '');
  const [pickKey, setPick] = useState<string>(selected.length > 0 ? 'selected' : 'all');
  const key = pickKey === 'selected' && selected.length === 0 ? 'all' : pickKey;
  const allIds = data.people.map(p => p.owner_id).filter((x): x is string => x !== null);
  let target: InsightTarget;
  if (key === 'selected') {
    target = { label: `選んだ人（${String(selected.length)}人）`, members: selected, vsLabel: '表の全員', vs: s => s.total };
  } else if (key.startsWith('team:')) {
    const tm = key.slice(5);
    target = { label: tm, members: data.people.filter(p => p.team === tm).map(p => p.owner_id).filter((x): x is string => x !== null), vsLabel: '表の全員', vs: s => s.total };
  } else {
    target = { label: '表の全員', members: null, vsLabel: null, vs: () => null };
  }
  const ids = target.members ?? allIds;
  const paths = ids.map(id => `/api/crm/talk-review/calls?owner=${encodeURIComponent(id)}&from=${from}&to=${to}`);
  const { data: callsList } = useMany<TalkCallsResponse>(paths);
  return (
    <div className="talk-viz" data-testid="talk-group-insight">
      <div className="lc-row talk-group-pick">
        <span className="w8-label">見る対象</span>
        <select className="lc-input lc-op" value={key} onChange={e => { setPick(e.target.value); }}>
          {selected.length > 0 && <option value="selected">選んだ人（{selected.length}人）</option>}
          <option value="all">表の全員</option>
          {teams.map(t => <option key={t} value={`team:${t}`}>{t}</option>)}
        </select>
        <span className="w8-subtle">{selected.length === 0 ? '表で名前の横のチェックを付けると、選んだ人で見られます。' : ''}比べる相手は {target.vsLabel ?? 'なし'}。</span>
      </div>
      {callsList === null ? <p className="w8-subtle" role="status">電話の判定を読み込み中…</p> : (
        <InsightBody key={key} target={target} vsMembers={allIds} from={from} to={to} days={daysOf(from, to)} calls={callsList.filter((c): c is TalkCallsResponse => c !== null)} />
      )}
    </div>
  );
}

function InsightBody({ target, vsMembers, from, to, days, calls, show = 'all', peers = [] }: { target: InsightTarget; vsMembers: string[]; from: string; to: string; days: string[]; calls: TalkCallsResponse[]; show?: InsightShow; peers?: Peer[] }) {
  const paths = [
    `/api/crm/talk-review/summary?from=${from}&to=${to}`,
    ...(days.length > 1 ? days.map(d => `/api/crm/talk-review/summary?from=${d}&to=${d}`) : []),
  ];
  const { data, failed } = useMany<TalkSummaryResponse>(paths);
  if (data === null) return <p className="w8-subtle" role="status">グラフを読み込み中…</p>;
  const period = data[0];
  if (period === null || period === undefined) return <p className="w8-subtle">グラフ用の集計を読めませんでした。</p>;
  const me = subjectRow(period, target);
  const vs = target.vsLabel === null ? null : target.vs(period);
  const n = activeN(period, target.members);
  const vsN = activeN(period, vsMembers);
  const daily = days.length > 1 ? data.slice(1) : [];
  const first = calls[0];
  const merged: TalkCallsResponse | null = first === undefined ? null : { ...first, calls: calls.flatMap(c => c.calls) };
  const on = (k: InsightShow) => show === 'all' || show === k;
  return (
    <>
      {failed && <p className="w8-subtle">一部の日の集計を読めませんでした。読めた日だけで描いています。</p>}
      {on('kpi') && (me === null ? <p className="w8-subtle">この期間の表に{target.label}の行がありません。</p> : <GroupKpis target={target} me={me} vs={vs} n={n} vsN={vsN} peers={peers.map(p => ({ ...p, row: peerRow(period, p.id) }))} />)}
      {show === 'kpi' && me !== null && vs !== null && <WeakPoints target={target} me={me} vs={vs} period={period} />}
      {show === 'all' && me !== null && (
        <GroupRadars
          d={period}
          rows={[
            { name: target.label, row: me, main: true },
            ...(vs !== null && target.vsLabel !== null ? [{ name: target.vsLabel, row: vs, main: false }] : []),
            ...(target.members === null ? period.team_totals.filter(t => t.team !== null).slice(0, 4).map(t => ({ name: t.name, row: t, main: false })) : []),
          ]}
        />
      )}
      {show !== 'kpi' && (
        <div className="w8-grid-2">
          {on('daily') && daily.length > 0 && me !== null && <DailyVolume target={target} days={days} daily={daily} peers={peers} />}
          {on('daily') && daily.length > 0 && me !== null && <DailyRates target={target} days={days} daily={daily} vsMembers={vsMembers} peers={peers} />}
          {on('daily') && daily.length === 0 && <p className="w8-subtle">期間を 2 日以上にすると、日ごとの推移が出ます。</p>}
          {on('items') && me !== null && <ItemsVsTeam target={target} me={me} team={vs} period={period} peers={peers.map(p => ({ ...p, row: peerRow(period, p.id) }))} />}
          {on('items') && merged !== null && <ItemsByWeek calls={merged} from={from} />}
          {on('calls') && merged !== null && <HourOfDay calls={merged} />}
          {on('calls') && merged !== null && <Duration calls={merged} />}
        </div>
      )}
    </>
  );
}

/** 比べる相手より低いところ (割合の差が大きい順に 3 つ) */
function WeakPoints({ target, me, vs, period }: { target: InsightTarget; me: TalkPersonRow; vs: TalkPersonRow; period: TalkSummaryResponse }) {
  const rows: { label: string; a: number | null; b: number | null; n: number }[] = [
    { label: '担当者と話せた割合', a: me.contact_rate_pct, b: vs.contact_rate_pct, n: me.outbound ?? 0 },
    { label: '日程切り率', a: me.date_proposal_rate_pct, b: vs.date_proposal_rate_pct, n: me.outbound ?? 0 },
    ...period.checks.filter(c => !isHearing(c)).map(c => {
      const mi = me.items.find(i => i.id === c.id);
      return { label: c.title, a: donePct(mi), b: donePct(vs.items.find(i => i.id === c.id)), n: mi?.applicable ?? 0 };
    }),
  ];
  const low = rows.filter(r => r.a !== null && r.b !== null && r.n >= 5 && r.b - r.a >= 3)
    .sort((x, y) => ((y.b ?? 0) - (y.a ?? 0)) - ((x.b ?? 0) - (x.a ?? 0))).slice(0, 3);
  return (
    <section className="w8-card talk-weak" data-testid="talk-weak">
      <h3 className="w8-section-title">{target.vsLabel}より低いところ（差が大きい順）</h3>
      {low.length === 0 ? <p className="w8-subtle">{target.vsLabel}より 3 ポイント以上低い項目はありません。</p> : (
        <ol className="talk-weak-list">
          {low.map(r => (
            <li key={r.label}>
              <span className="talk-weak-name">{r.label}</span>
              <span className="talk-diff-bad">{fmtPct(r.a)} ▼</span>
              <span className="w8-subtle">{target.vsLabel} {fmtPct(r.b)}（{Math.round((r.b ?? 0) - (r.a ?? 0))} ポイント差）</span>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}

type PeerWithRow = Peer & { row: TalkPersonRow | null };

function GroupKpis({ target, me, vs, n, vsN, peers }: { target: InsightTarget; me: TalkPersonRow; vs: TalkPersonRow | null; n: number; vsN: number; peers: PeerWithRow[] }) {
  const one = target.members !== null && target.members.length === 1;
  const perHead = (v: number | null, k: number) => (v === null ? null : Math.round(v / k));
  const others = (get: (r: TalkPersonRow) => number | null) => peers.map(p => ({ name: p.row?.name ?? p.id, mark: p.mark, color: p.color, v: p.row === null ? null : get(p.row) }));
  return (
    <div className="w8-kpis talk-viz-kpis">
      <Kpi title={one ? `発信数（${target.vsLabel ?? ''}は1人平均）` : '発信数（1人平均）'} me={one ? me.outbound : perHead(me.outbound, n)} team={vs === null ? null : perHead(vs.outbound, vsN)} teamLabel={target.vsLabel} unit="本" others={others(r => r.outbound)} />
      <Kpi title="担当者と話せた割合（発信のうち）" me={me.contact_rate_pct} team={vs?.contact_rate_pct ?? null} teamLabel={target.vsLabel} unit="%" others={others(r => r.contact_rate_pct)} />
      <Kpi title="日程切り率（日程を出した ÷ 発信）" me={me.date_proposal_rate_pct} team={vs?.date_proposal_rate_pct ?? null} teamLabel={target.vsLabel} unit="%" others={others(r => r.date_proposal_rate_pct)} />
      <Kpi title={`アポ率（アポ ${String(me.appointments)} 件 ÷ 架電）`} me={me.appointment_rate_pct} team={vs?.appointment_rate_pct ?? null} teamLabel={target.vsLabel} unit="%" digits={2} others={others(r => r.appointment_rate_pct)} />
    </div>
  );
}

function DailyVolume({ target, days, daily, peers }: { target: InsightTarget; days: string[]; daily: (TalkSummaryResponse | null)[]; peers: Peer[] }) {
  const rows = days.map((d, i) => ({ d, p: subjectRow(daily[i] ?? null, target) }));
  const worked = rows.filter(r => (r.p?.outbound ?? 0) > 0);
  const avg = worked.length === 0 ? 0 : Math.round(worked.reduce((s, r) => s + (r.p?.outbound ?? 0), 0) / worked.length);
  const max = worked.reduce((m, r) => ((r.p?.outbound ?? 0) > (m?.p?.outbound ?? 0) ? r : m), worked[0] ?? rows[0]);
  const line = (name: string, color: string, symbol: string, data: (number | null)[], axis = 0) => ({ name, type: 'line', yAxisIndex: axis, data, symbol, symbolSize: 7, lineStyle: { color, width: 2, type: axis === 1 ? 'dashed' : 'solid' }, itemStyle: { color }, connectNulls: false });
  const lb = legendBelow(4 + peers.length, 6);
  const option = {
    tooltip: TOOLTIP,
    legend: lb.legend,
    grid: { left: 44, right: 44, top: 30, bottom: lb.bottom },
    xAxis: { type: 'category', data: days.map(md), ...AXIS },
    yAxis: [{ type: 'value', name: '本', nameTextStyle: { color: C.sub }, ...AXIS }, { type: 'value', name: 'アポ', nameTextStyle: { color: C.sub }, ...AXIS, splitLine: { show: false }, minInterval: 1 }],
    series: [
      line('発信', C.me, 'circle', rows.map(r => r.p?.outbound ?? null)),
      line('架電（つながった）', CV.purple, 'rect', rows.map(r => r.p?.dials ?? null)),
      line('接触', C.date, 'diamond', rows.map(r => r.p?.contacts ?? null)),
      line('アポ（右の目盛り・破線）', C.apo, 'triangle', rows.map(r => (r.p === null || (r.p.outbound ?? 0) === 0 ? null : r.p.appointments)), 1),
      ...peers.map(pe => ({ ...line(`発信（${peerRow(daily.find(x => x !== null) ?? null, pe.id)?.name ?? pe.id}）`, pe.color, pe.symbol, days.map((_, i) => { const r = peerRow(daily[i] ?? null, pe.id); return r === null || (r.outbound ?? 0) === 0 ? null : r.outbound; })), lineStyle: { color: pe.color, width: 1.5, type: 'dotted' } })),
    ],
  };
  return (
    <Section title="日ごとの発信・架電・接触・アポ" says={worked.length === 0 ? 'この期間に発信した日はありません。' : `${target.label}が発信した日は ${String(worked.length)} 日、1 日平均 ${String(avg)} 本。いちばん多い日は ${md(max?.d ?? '')}（${String(max?.p?.outbound ?? 0)} 本）。アポだけ右の目盛り（破線）。`}>
      <EChart testId="talk-viz-daily-volume" option={option} height={260 + lb.bottom - 24} />
    </Section>
  );
}

/** 凡例をグラフの下に置き、項目の数に合わせて余白を取る (凡例がグラフに重ならないように) */
function legendBelow(n: number, perRow = 4): { legend: object; bottom: number } {
  const rowsN = Math.max(1, Math.ceil(n / perRow));
  return { legend: { ...LEGEND, top: undefined, bottom: 0, itemGap: 14 }, bottom: 30 + rowsN * 22 };
}

function DailyRates({ target, days, daily, vsMembers, peers }: { target: InsightTarget; days: string[]; daily: (TalkSummaryResponse | null)[]; vsMembers: string[]; peers: Peer[] }) {
  const [metric, setMetric] = useState<'contact' | 'date'>('contact');
  const get = (r: TalkPersonRow | null) => round1(r === null ? null : metric === 'contact' ? r.contact_rate_pct : r.date_proposal_rate_pct);
  const mLabel = metric === 'contact' ? '担当者と話せた割合' : '日程切り率';
  const rows = days.map((d, i) => { const s = daily[i] ?? null; return { d, p: subjectRow(s, target), t: s === null || target.vsLabel === null ? null : target.vs(s) }; });
  const below = rows.filter(r => get(r.p) !== null && get(r.t) !== null && (get(r.p) ?? 0) < (get(r.t) ?? 0)).length;
  const shown = rows.filter(r => get(r.p) !== null).length;
  const vsL = target.vsLabel;
  const one = target.members !== null && target.members.length === 1;
  const perHead = (row: TalkPersonRow | null, s: TalkSummaryResponse | null, members: string[] | null) =>
    row === null || s === null || (row.outbound ?? 0) === 0 ? null : Math.round((row.appointments / activeN(s, members)) * 10) / 10;
  const meName = one ? target.label : `${target.label}・1人あたり`;
  const lines: object[] = [
    { name: `${mLabel}（${target.label}）`, type: 'line', symbol: 'circle', symbolSize: 8, data: rows.map(r => get(r.p)), lineStyle: { color: C.me, width: 3 }, itemStyle: { color: C.me }, connectNulls: true },
  ];
  const bars: object[] = [
    { name: `アポ（${meName}）`, type: 'bar', yAxisIndex: 1, z: 1, data: rows.map((r, i) => (one ? ((r.p?.outbound ?? 0) === 0 ? null : (r.p?.appointments ?? null)) : perHead(r.p, daily[i] ?? null, target.members))), itemStyle: { color: C.apo, opacity: 0.35 } },
  ];
  if (vsL !== null) {
    lines.push({ name: `${mLabel}（${vsL}）`, type: 'line', symbol: 'emptyCircle', symbolSize: 6, data: rows.map(r => get(r.t)), lineStyle: { color: C.team, type: 'dashed' }, itemStyle: { color: C.team }, connectNulls: true });
    bars.push({ name: `アポ（${vsL}・1人あたり）`, type: 'bar', yAxisIndex: 1, z: 1, data: rows.map((r, i) => perHead(r.t, daily[i] ?? null, vsMembers)), itemStyle: { color: CV.grey, opacity: 0.4, decal: { symbol: 'rect', dashArrayX: [1, 0], dashArrayY: [2, 3], rotation: -0.8, color: 'rgba(15,23,42,0.5)' } } });
  }
  for (const pe of peers) {
    const nm = peerRow(daily.find(x => x !== null) ?? null, pe.id)?.name ?? pe.id;
    const at = (i: number) => peerRow(daily[i] ?? null, pe.id);
    lines.push({ name: `${mLabel}（${pe.mark}${nm}）`, type: 'line', symbol: pe.symbol, symbolSize: 8, data: days.map((_, i) => get(at(i))), lineStyle: { color: pe.color, width: 2, type: 'dotted' }, itemStyle: { color: pe.color }, connectNulls: true });
    bars.push({ name: `アポ（${pe.mark}${nm}）`, type: 'bar', yAxisIndex: 1, z: 1, data: days.map((_, i) => { const r = at(i); return r === null || (r.outbound ?? 0) === 0 ? null : r.appointments; }), itemStyle: { color: pe.color, opacity: 0.45 } });
  }
  const series = [...bars, ...lines];
  const lb = legendBelow(series.length, 3);
  const option = {
    tooltip: { ...TOOLTIP, formatter: (ps: { seriesName: string; value: unknown; marker: string; axisValueLabel: string }[]) => [ps[0]?.axisValueLabel ?? '', ...ps.map(p => `${p.marker}${p.seriesName}: ${typeof p.value === 'number' ? (p.seriesName.startsWith('アポ') ? String(p.value) : `${p.value.toFixed(1)}%`) : '-'}`)].join('<br/>') },
    legend: lb.legend,
    grid: { left: 40, right: 40, top: 24, bottom: lb.bottom },
    xAxis: { type: 'category', data: days.map(md), ...AXIS },
    yAxis: [
      { type: 'value', ...AXIS, axisLabel: { ...AXIS.axisLabel, formatter: '{value}%' } },
      { type: 'value', name: 'アポ', nameTextStyle: { color: C.sub }, ...AXIS, splitLine: { show: false }, minInterval: one ? 1 : 0 },
    ],
    series,
  };
  return (
    <Section title={vsL === null ? '日ごとの担当者と話せた割合・日程切り率' : `日ごとの担当者と話せた割合・日程切り率（${vsL}と比べて）`} says={shown === 0 ? '発信した日がありません。' : vsL === null ? `発信した日は ${String(shown)} 日。` : `発信した ${String(shown)} 日のうち、${mLabel}が${vsL}より低かった日は ${String(below)} 日。線が${mLabel}、棒がアポ（右の目盛り）。`}>
      <div className="talk-tabs talk-metric-switch" role="tablist" aria-label="線の指標">
        <button type="button" role="tab" aria-selected={metric === 'contact'} className={metric === 'contact' ? 'talk-tab is-active' : 'talk-tab'} onClick={() => { setMetric('contact'); }}>担当者と話せた割合</button>
        <button type="button" role="tab" aria-selected={metric === 'date'} className={metric === 'date' ? 'talk-tab is-active' : 'talk-tab'} onClick={() => { setMetric('date'); }}>日程切り率</button>
      </div>
      <EChart testId="talk-viz-daily-rates" option={option} height={300 + lb.bottom - 24} />
    </Section>
  );
}

function ItemsVsTeam({ target, me, team, period, peers = [] }: { target: InsightTarget; me: TalkPersonRow; team: TalkPersonRow | null; period: TalkSummaryResponse; peers?: PeerWithRow[] }) {
  const checks = period.checks.filter(c => !isHearing(c));
  const rows = checks.map(c => {
    const mi = me.items.find(i => i.id === c.id);
    const ti = team?.items.find(i => i.id === c.id);
    return { c, me: round1(donePct(mi)), team: team === null ? null : round1(donePct(ti)), n: mi?.applicable ?? 0 };
  }).filter(r => r.me !== null);
  const vsL = target.vsLabel;
  const low = (r: { me: number | null; team: number | null }) => r.team !== null && r.me !== null && r.me < r.team - 10;
  const worst = rows.filter(r => r.team !== null && r.n >= 5).sort((a, b) => (a.me ?? 0) - (b.me ?? 0) - ((a.team ?? 0) - (b.team ?? 0)))[0];
  // 低い項目は別の系列 (オレンジ) にして凡例に出す。同じ段に重ねるので棒の位置は変わらない
  const series: object[] = [
    { name: target.label, type: 'bar', stack: 'me', data: rows.map(r => (low(r) ? null : r.me)), itemStyle: { color: C.me }, barGap: '10%' },
  ];
  if (vsL !== null) {
    series.push({ name: `${vsL}より 10 ポイント以上低い（斜線）`, type: 'bar', stack: 'me', data: rows.map(r => (low(r) ? r.me : null)), itemStyle: { color: C.bad, decal: { symbol: 'rect', dashArrayX: [1, 0], dashArrayY: [3, 3], rotation: -0.8, color: 'rgba(15,23,42,0.7)' } } });
    series.push({ name: vsL, type: 'bar', data: rows.map(r => r.team), itemStyle: { color: C.team } });
  }
  for (const pe of peers) {
    if (pe.row === null) continue;
    const pr = pe.row;
    series.push({ name: `${pe.mark} ${pr.name}`, type: 'bar', data: rows.map(r => round1(donePct(pr.items.find(i => i.id === r.c.id)))), itemStyle: { color: pe.color } });
  }
  const option = {
    tooltip: { ...TOOLTIP, trigger: 'axis' as const, axisPointer: { type: 'shadow' }, valueFormatter: (v: unknown) => (typeof v === 'number' ? `${v.toFixed(1)}%` : '-') },
    legend: LEGEND,
    grid: { left: 230, right: 24, top: 30, bottom: 20 },
    xAxis: { type: 'value', max: 100, ...AXIS, axisLabel: { ...AXIS.axisLabel, formatter: '{value}%' } },
    yAxis: { type: 'category', inverse: true, data: rows.map(r => `${r.c.title}（${String(r.n)}本）`), ...AXIS, axisLabel: { color: C.text, fontSize: 11, width: 220, overflow: 'truncate' } },
    series,
  };
  return (
    <Section
      title="トークの項目ごとの「できた割合」"
      says={rows.length === 0 ? '判定した電話がありません。' : vsL === null ? 'まとまりを選ぶと、表の全員と比べられます。' : worst === undefined ? `項目ごとの本数が少なく、${vsL}とは比べにくい期間です。` : `${vsL}との差がいちばん大きいのは${q(worst.c.title)}（${target.label} ${fmtPct(worst.me)}、${vsL} ${fmtPct(worst.team)}）。`}
    >
      <EChart testId="talk-viz-items" option={option} height={Math.max(220, rows.length * (34 + peers.length * 12) + 60)} />
    </Section>
  );
}

/** 「日時に合意」は文字起こしの判定。HubSpot のアポ (アポ日確定に入った取引) とは数え方が違う */
const AGREE_NOTE = '「日時に合意」は、その電話の文字起こしで商談の日時に合意したと判定した電話で、HubSpot のアポ（アポ日確定）とは別に数えています。';

const jstDate = (iso: string): string => new Date(new Date(iso).getTime() + 9 * 3600_000).toISOString().slice(0, 10);
const jstHour = (iso: string): number => new Date(new Date(iso).getTime() + 9 * 3600_000).getUTCHours();

function ItemsByWeek({ calls, from }: { calls: TalkCallsResponse; from: string }) {
  const judged = calls.calls.filter(c => c.status === 'judged');
  const checks = calls.checks.filter(c => !isHearing(c));
  // 期間の最初の日から 7 日ずつに分ける
  const weekOf = (d: string) => Math.floor((Date.parse(d) - Date.parse(from)) / (7 * 86_400_000));
  const weeks = [...new Set(judged.map(c => weekOf(jstDate(c.call_at))))].sort((a, b) => a - b);
  const label = (w: number) => `${md(addDays(from, w * 7))}〜`;
  const series = weeks.map((w, i) => {
    const inWeek = judged.filter(c => weekOf(jstDate(c.call_at)) === w);
    return {
      name: `${label(w)}（${String(inWeek.length)}本）`,
      type: 'bar',
      itemStyle: { color: i === weeks.length - 1 ? C.me : '#475569' },
      data: checks.map(ch => {
        let done = 0, app = 0;
        for (const c of inWeek) {
          const m = c.items.find(x => x.id === ch.id);
          if (m === undefined || m.status === 'na') continue;
          app++;
          if (m.status === 'done') done++;
        }
        return app === 0 ? null : Math.round((done / app) * 1000) / 10;
      }),
    };
  });
  let says = '判定した電話が 1 週分だけなので、週の比較はできません。';
  if (weeks.length >= 2) {
    const a = series[series.length - 2]?.data ?? [];
    const b = series[series.length - 1]?.data ?? [];
    const diffs = checks.map((ch, i) => { const x = b[i] ?? null; const y = a[i] ?? null; return { ch, d: x !== null && y !== null ? x - y : null }; }).filter(x => x.d !== null);
    const up = [...diffs].sort((x, y) => (y.d ?? 0) - (x.d ?? 0))[0];
    const down = [...diffs].sort((x, y) => (x.d ?? 0) - (y.d ?? 0))[0];
    says = up === undefined ? '週の比較ができる項目がありません。' : `前の週より上がったのは${q(up.ch.title)}（${(up.d ?? 0) > 0 ? '+' : ''}${(up.d ?? 0).toFixed(0)} ポイント）、下がったのは${q(down?.ch.title ?? '')}（${(down?.d ?? 0).toFixed(0)} ポイント）。青が直近の週。`;
  }
  const option = {
    tooltip: { ...TOOLTIP, axisPointer: { type: 'shadow' }, valueFormatter: (v: unknown) => (typeof v === 'number' ? `${v.toFixed(1)}%` : '-') },
    legend: LEGEND,
    grid: { left: 230, right: 24, top: 30, bottom: 20 },
    xAxis: { type: 'value', max: 100, ...AXIS, axisLabel: { ...AXIS.axisLabel, formatter: '{value}%' } },
    yAxis: { type: 'category', inverse: true, data: checks.map(c => c.title), ...AXIS, axisLabel: { color: C.text, fontSize: 11, width: 220, overflow: 'truncate' } },
    series,
  };
  return (
    <Section title="週ごとの「できた割合」の変化" says={says}>
      <EChart testId="talk-viz-weeks" option={option} height={Math.max(220, checks.length * 34 + 60)} />
    </Section>
  );
}

function HourOfDay({ calls }: { calls: TalkCallsResponse }) {
  const hours = Array.from({ length: 13 }, (_, i) => i + 8);
  const judged = calls.calls.filter(c => c.status === 'judged');
  const all = hours.map(h => judged.filter(c => jstHour(c.call_at) === h).length);
  const ok = hours.map(h => judged.filter(c => jstHour(c.call_at) === h && c.outcome === '日程が決まった').length);
  const best = hours.map((h, i) => ({ h, n: all[i] ?? 0, r: (all[i] ?? 0) >= 5 ? (ok[i] ?? 0) / (all[i] ?? 1) : -1 })).sort((a, b) => b.r - a.r)[0];
  const option = {
    tooltip: TOOLTIP,
    legend: LEGEND,
    grid: { left: 40, right: 16, top: 30, bottom: 24 },
    xAxis: { type: 'category', data: hours.map(h => `${String(h)}時`), ...AXIS },
    yAxis: { type: 'value', minInterval: 1, ...AXIS },
    series: [
      { name: '話せた電話', type: 'bar', data: all, itemStyle: { color: C.me } },
      { name: 'うち電話で商談の日時に合意', type: 'bar', data: ok, itemStyle: { color: C.apo }, barGap: '-100%' },
    ],
  };
  return (
    <Section title="時間帯ごとの話せた電話と、商談の日時に合意した電話" says={(best === undefined || best.r < 0 ? '時間帯ごとの本数が少なく、比べにくい期間です。' : `日時に合意した割合がいちばん高いのは ${String(best.h)} 時台（${String(best.n)} 本中 ${String(Math.round(best.r * best.n))} 本）。`) + AGREE_NOTE}>
      <EChart testId="talk-viz-hours" option={option} height={240} />
    </Section>
  );
}

function Duration({ calls }: { calls: TalkCallsResponse }) {
  const judged = calls.calls.filter(c => c.status === 'judged');
  const buckets: [string, (s: number) => boolean][] = [
    ['1分未満', s => s < 60], ['1〜2分', s => s >= 60 && s < 120], ['2〜5分', s => s >= 120 && s < 300], ['5〜10分', s => s >= 300 && s < 600], ['10分以上', s => s >= 600],
  ];
  const all = buckets.map(([, f]) => judged.filter(c => f(c.duration_sec)).length);
  const ok = buckets.map(([, f]) => judged.filter(c => f(c.duration_sec) && c.outcome === '日程が決まった').length);
  const short = all[0] ?? 0;
  const option = {
    tooltip: TOOLTIP,
    legend: LEGEND,
    grid: { left: 40, right: 16, top: 30, bottom: 24 },
    xAxis: { type: 'category', data: buckets.map(b => b[0]), ...AXIS },
    yAxis: { type: 'value', minInterval: 1, ...AXIS },
    series: [
      { name: '話せた電話', type: 'bar', data: all, itemStyle: { color: C.me } },
      { name: 'うち電話で商談の日時に合意', type: 'bar', data: ok, itemStyle: { color: C.apo }, barGap: '-100%' },
    ],
  };
  return (
    <Section title="電話の長さ" says={judged.length === 0 ? '判定した電話がありません。' : `話せた電話 ${String(judged.length)} 本のうち、1 分未満で終わったのは ${String(short)} 本（${String(Math.round((short / judged.length) * 100))}%）。${AGREE_NOTE}`}>
      <EChart testId="talk-viz-duration" option={option} height={240} />
    </Section>
  );
}

// ------------------------------------------------------------ 全員の表の上

export function TalkTeamScatter({ data, onOpen }: { data: TalkSummaryResponse; onOpen: (ownerId: string) => void }) {
  // アポを数えている途中はアポ率が低く出るので描かない (数え終わると集計の読み直しで出る)
  if (data.counting_days.length > 0) return <p className="w8-subtle" data-testid="talk-scatter-counting">担当者と話せた割合とアポ率の散らばりは、アポを数え終わってから出します。</p>;
  const people = data.people.filter(p => p.owner_id !== null && (p.outbound ?? 0) >= 50 && p.contact_rate_pct !== null && p.appointment_rate_pct !== null);
  if (people.length < 3) return null;
  const teams = [...new Set(people.map(p => p.team ?? 'チームなし'))];
  const palette = [CV.blue, CV.orange, CV.green, CV.purple, CV.yellow];
  const shapes = ['circle', 'triangle', 'diamond', 'rect', 'pin'];
  const t = data.total;
  const option = {
    tooltip: {
      trigger: 'item' as const, backgroundColor: '#0f172a', borderColor: '#475569', textStyle: { color: '#e2e8f0' },
      formatter: (p: { data: { name: string; value: number[] } }) => `${p.data.name}<br/>担当者と話せた割合 ${String(p.data.value[0]?.toFixed(1))}%<br/>アポ率 ${String(p.data.value[1]?.toFixed(2))}%<br/>発信 ${String(p.data.value[2])} 本`,
    },
    legend: LEGEND,
    grid: { left: 50, right: 24, top: 56, bottom: 40 },
    xAxis: { type: 'value', name: '担当者と話せた割合', nameLocation: 'middle', nameGap: 26, nameTextStyle: { color: C.sub }, ...AXIS, axisLabel: { ...AXIS.axisLabel, formatter: '{value}%' } },
    yAxis: { type: 'value', name: 'アポ率', nameTextStyle: { color: C.sub }, ...AXIS, axisLabel: { ...AXIS.axisLabel, formatter: '{value}%' } },
    series: teams.map((tm, i) => ({
      name: tm,
      type: 'scatter',
      symbolSize: (v: number[]) => Math.max(8, Math.sqrt(v[2] ?? 0) * 0.8),
      symbol: shapes[i % shapes.length], itemStyle: { color: palette[i % palette.length], opacity: 0.9 },
      data: people.filter(p => (p.team ?? 'チームなし') === tm).map(p => ({ name: p.name, id: p.owner_id, value: [round1(p.contact_rate_pct), p.appointment_rate_pct, p.outbound] })),
      markLine: i === 0 ? {
        silent: true, symbol: 'none', lineStyle: { color: C.team, type: 'dashed' }, label: { color: C.sub, formatter: '{b}', position: 'insideEndTop' },
        data: [
          ...(t.contact_rate_pct === null ? [] : [{ name: '全体の担当者と話せた割合', xAxis: t.contact_rate_pct }]),
          ...(t.appointment_rate_pct === null ? [] : [{ name: '全体のアポ率', yAxis: t.appointment_rate_pct }]),
        ],
      } : undefined,
    })),
  };
  const highContactLowApo = people.filter(p => (p.contact_rate_pct ?? 0) >= (t.contact_rate_pct ?? 0) && (p.appointment_rate_pct ?? 0) < (t.appointment_rate_pct ?? 0)).length;
  return (
    <details className="talk-more talk-viz-team" open>
      <summary>グラフで見る（担当者と話せた割合 × アポ率）</summary>
      <Section
        title="担当者と話せた割合とアポ率の散らばり"
        says={`発信 50 本以上の ${String(people.length)} 人。点が大きいほど発信が多い人。右下（担当者と話せた割合は全体以上なのにアポ率が全体未満）の人が ${String(highContactLowApo)} 人います。点を押すとその人の集計が開きます。`}
      >
        <EChart
          testId="talk-viz-scatter"
          option={option}
          height={340}
          onReady={inst => {
            inst.off('click');
            inst.on('click', e => { const id = (e.data as { id?: unknown } | undefined)?.id; if (typeof id === 'string') onOpen(id); });
          }}
        />
      </Section>
    </details>
  );
}

