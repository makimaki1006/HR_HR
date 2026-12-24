// トークの振り返り: 時間帯・曜日・月の中の位置ごとの架電量とアポ率。
// 「どこに架電を寄せるとアポが取れやすいか」を見る。全体のタブと、人を開いたとき (人どうし・チームと比べる) の両方で使う。
// データ: 人 x 日 x 時間帯 の [発信数, 架電数, アポ数] (/api/crm/talk-review/timeseries)。期間は画面で選んだ期間。
import { useEffect, useState, type ReactNode } from 'react';
import { apiGet } from '../../api/client';
import type { TalkTimeseriesResponse } from '../../generated/TalkTimeseriesResponse';
import { EChart } from '../../components/EChart';
import { CV, PEERS } from './talkColors';
import { TalkPeerScores } from './TalkPeerScores';

export type TrendData = TalkTimeseriesResponse;

const C = { me: CV.blue, team: CV.grey, apo: CV.orange, good: CV.good, bad: CV.bad, text: '#cbd5e1', sub: '#94a3b8', line: '#334155' };

const AXIS = { axisLabel: { color: C.sub, fontSize: 11 }, axisLine: { lineStyle: { color: C.line } }, splitLine: { lineStyle: { color: '#1e293b' } } };
const LEGEND = { textStyle: { color: C.text }, top: 0 };
const TOOLTIP = { trigger: 'axis' as const, backgroundColor: '#0f172a', borderColor: '#475569', textStyle: { color: '#e2e8f0' } };
const WD = ['日', '月', '火', '水', '木', '金', '土'];
const HOURS = Array.from({ length: 11 }, (_, i) => i + 9); // 9〜19 時
const WEEKDAYS = [1, 2, 3, 4, 5];
const MONTH_PARTS: [string, (d: number) => boolean][] = [['月初（1〜10日）', d => d <= 10], ['中旬（11〜20日）', d => d > 10 && d <= 20], ['月末（21日〜）', d => d > 20]];

interface Sum { out: number; dial: number; apo: number }
const zero = (): Sum => ({ out: 0, dial: 0, apo: 0 });
const pct = (s: Sum): number | null => (s.dial > 0 ? Math.round((s.apo / s.dial) * 10000) / 100 : null);
const wdOf = (ymd: string): number => new Date(`${ymd}T00:00:00Z`).getUTCDay();
function mondayOf(ymd: string): string {
  const t = Date.parse(`${ymd}T00:00:00Z`);
  const wd = new Date(t).getUTCDay();
  return new Date(t - ((wd + 6) % 7) * 86_400_000).toISOString().slice(0, 10);
}
const md = (ymd: string) => `${String(Number(ymd.slice(5, 7)))}/${String(Number(ymd.slice(8, 10)))}`;
const fmtP = (v: number | null) => (v === null ? '-' : `${v.toFixed(2)}%`);
const fmtN = (v: number) => v.toLocaleString('ja-JP');

/** 条件に合うセルを key ごとに足す */
function group<K>(cells: TrendData['cells'], keep: (owner: string) => boolean, key: (d: string, h: number) => K | null): Map<K, Sum> {
  const m = new Map<K, Sum>();
  for (const [o, d, h, out, dial, apo] of cells) {
    if (!keep(o)) continue;
    const k = key(d, h);
    if (k === null) continue;
    const s = m.get(k) ?? zero();
    s.out += out; s.dial += dial; s.apo += apo;
    m.set(k, s);
  }
  return m;
}

/** 取り込み中 (過去の日の発信・数え終わっていないアポ) の間は 15 秒おきに読み直す */
export function useTrendData(from: string, to: string): { data: TrendData | null; failed: boolean } {
  const [st, setSt] = useState<{ data: TrendData | null; failed: boolean }>({ data: null, failed: false });
  const [tick, setTick] = useState(0);
  useEffect(() => {
    const ctl = new AbortController();
    const q = new URLSearchParams({ from, to }).toString();
    let timer: ReturnType<typeof setTimeout> | undefined;
    void apiGet<TrendData>(`/api/crm/talk-review/timeseries?${q}`, { signal: ctl.signal, timeoutMs: 60_000 }).then(r => {
      if (ctl.signal.aborted) return;
      setSt(r.ok ? { data: r.data, failed: false } : { data: null, failed: true });
      if (r.ok && (r.data.dials_pending || r.data.counting_days.length > 0)) {
        timer = setTimeout(() => { setTick(t => t + 1); }, 15_000);
      }
    });
    return () => { ctl.abort(); if (timer !== undefined) clearTimeout(timer); };
  }, [from, to, tick]);
  return st;
}

/** 取り込み中・読めないときの 1 行 */
function Pending({ data }: { data: TrendData }) {
  const msgs: string[] = [];
  if (data.dials_pending) msgs.push('過去の日の架電を Zoom から取り込んでいます。終わると自動で入れ替わります（期間が長いと数分かかります）。');
  if (data.dials_unavailable) msgs.push('Zoom から架電を読めなかったため、架電数とアポ率は出ていません。');
  if (data.counting_days.length > 0) msgs.push(`${String(data.counting_days.length)} 日分のアポはまだ数えている途中です。`);
  return msgs.length === 0 ? null : <p className="w8-subtle" role="status">{msgs.join(' ')}</p>;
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

/** 比べる系列 (全体のタブなら チーム別、人なら 本人・チーム・選んだ人) */
interface Series { name: string; keep: (owner: string) => boolean; color: string; symbol?: string | undefined; dashed?: boolean; main?: boolean }

/** 区切り (時間帯・曜日・月の位置) ごとの 架電数の棒 + アポ率の線 */
function BucketChart<K extends string | number>({ testId, labels, keys, keyOf, series, cells, minDials, title, says }: {
  testId: string; labels: string[]; keys: K[]; keyOf: (d: string, h: number) => K | null; series: Series[];
  cells: TrendData['cells']; minDials: number; title: string; says: (main: Map<K, Sum>) => ReactNode;
}) {
  const groups = series.map(s => group(cells, s.keep, keyOf));
  const main = groups[series.findIndex(s => s.main)] ?? groups[0] ?? new Map<K, Sum>();
  const mainTotal = [...main.values()].reduce((a, s) => a + s.dial, 0);
  const option = {
    tooltip: {
      ...TOOLTIP,
      formatter: (ps: { seriesName: string; dataIndex: number; value: unknown }[]) => {
        const i = ps[0]?.dataIndex ?? 0;
        const lines = series.map((s, si) => {
          const k = keys[i];
          const v = (k === undefined ? undefined : groups[si]?.get(k)) ?? zero();
          return `${s.name}: アポ率 ${fmtP(v.dial >= minDials ? pct(v) : null)}（アポ ${String(v.apo)} / 架電 ${fmtN(v.dial)}）`;
        });
        return [labels[i], ...lines].join('<br/>');
      },
    },
    legend: LEGEND,
    grid: { left: 50, right: 50, top: 70, bottom: 24 },
    xAxis: { type: 'category', data: labels, ...AXIS },
    yAxis: [
      { type: 'value', name: '架電の割合', nameTextStyle: { color: C.sub }, ...AXIS, axisLabel: { ...AXIS.axisLabel, formatter: '{value}%' } },
      { type: 'value', name: 'アポ率', nameTextStyle: { color: C.sub }, ...AXIS, splitLine: { show: false }, axisLabel: { ...AXIS.axisLabel, formatter: '{value}%' } },
    ],
    series: [
      {
        name: `${series.find(s => s.main)?.name ?? ''}の架電の割合`, type: 'bar', itemStyle: { color: '#1e40af' },
        data: keys.map(k => (mainTotal > 0 ? Math.round(((main.get(k)?.dial ?? 0) / mainTotal) * 1000) / 10 : 0)),
      },
      ...series.map((s, si) => ({
        name: `${s.name}のアポ率`, type: 'line', yAxisIndex: 1, connectNulls: false,
        lineStyle: { color: s.color, type: s.dashed === true ? 'dashed' : 'solid', width: s.main === true ? 3 : 2 },
        symbol: s.symbol ?? 'circle', symbolSize: s.main === true ? 8 : 7, itemStyle: { color: s.color },
        data: keys.map(k => { const v = groups[si]?.get(k) ?? zero(); return v.dial >= minDials ? pct(v) : null; }),
      })),
    ],
  };
  return (
    <Section title={title} says={says(main)}>
      <EChart testId={testId} option={option} height={310} />
    </Section>
  );
}

/** 一番アポ率の高い区切りと、そこへの架電の割合を文にする */
function bestSays<K>(main: Map<K, Sum>, keys: K[], labels: string[], minDials: number, unit: string): string {
  const total = [...main.values()].reduce((a, s) => ({ dial: a.dial + s.dial, apo: a.apo + s.apo, out: 0 }), zero());
  const avg = pct(total);
  const rows = keys.map((k, i) => ({ label: labels[i] ?? '', s: main.get(k) ?? zero() })).filter(r => r.s.dial >= minDials);
  if (rows.length === 0 || avg === null || total.dial === 0) return 'この区切りで比べられるほどの架電がありません。';
  const best = [...rows].sort((a, b) => (pct(b.s) ?? 0) - (pct(a.s) ?? 0))[0];
  const worst = [...rows].sort((a, b) => (pct(a.s) ?? 0) - (pct(b.s) ?? 0))[0];
  if (best === undefined || worst === undefined) return '';
  const share = Math.round((best.s.dial / total.dial) * 100);
  // 「しか」は、均等に分けたときの割合より少ないときだけ付ける
  const few = share < 100 / rows.length;
  return `アポ率がいちばん高い${unit}は ${best.label}（${fmtP(pct(best.s))}、平均 ${fmtP(avg)}）で、架電はその${unit}に全体の ${String(share)}% ${few ? 'しか回っていません' : '回っています'}。いちばん低いのは ${worst.label}（${fmtP(pct(worst.s))}）。`;
}

function WeeklyChart({ cells, series, title }: { cells: TrendData['cells']; series: Series[]; title: string }) {
  const groups = series.map(s => group(cells, s.keep, d => mondayOf(d)));
  const weeks = [...new Set(groups.flatMap(g => [...g.keys()]))].sort();
  const main = groups[series.findIndex(s => s.main)] ?? groups[0] ?? new Map<string, Sum>();
  const firstWeek = weeks.find(w => (main.get(w)?.dial ?? 0) > 0) ?? '';
  const first = main.get(firstWeek) ?? zero();
  const last = main.get(weeks[weeks.length - 2] ?? '') ?? zero(); // 最後の週は途中のことがあるので 1 つ前
  const option = {
    tooltip: { ...TOOLTIP },
    legend: LEGEND,
    grid: { left: 60, right: 50, top: 70, bottom: 24 },
    xAxis: { type: 'category', data: weeks.map(w => `${md(w)}週`), ...AXIS },
    yAxis: [
      { type: 'value', name: '架電数', nameTextStyle: { color: C.sub }, ...AXIS },
      { type: 'value', name: 'アポ率', nameTextStyle: { color: C.sub }, ...AXIS, splitLine: { show: false }, axisLabel: { ...AXIS.axisLabel, formatter: '{value}%' } },
    ],
    series: [
      { name: `${series.find(s => s.main)?.name ?? ''}の架電数`, type: 'bar', itemStyle: { color: '#1e40af' }, data: weeks.map(w => main.get(w)?.dial ?? 0) },
      ...series.map((s, si) => ({
        name: `${s.name}のアポ率`, type: 'line', yAxisIndex: 1,
        lineStyle: { color: s.color, type: s.dashed === true ? 'dashed' : 'solid', width: s.main === true ? 3 : 2 }, symbol: s.symbol ?? 'circle', symbolSize: s.main === true ? 8 : 7, itemStyle: { color: s.color },
        data: weeks.map(w => pct(groups[si]?.get(w) ?? zero())),
      })),
    ],
  };
  return (
    <Section title={title} says={weeks.length < 3 ? '週の数が少なく、流れは読めません。' : `最初に架電のある週（${md(firstWeek)}週）は架電 ${fmtN(first.dial)} 本・アポ率 ${fmtP(pct(first))}、直近の終わった週は架電 ${fmtN(last.dial)} 本・アポ率 ${fmtP(pct(last))}。最後の週は途中までの数です。`}>
      <EChart testId="talk-trend-weekly" option={option} height={280} />
    </Section>
  );
}

/** 曜日 x 時間帯のアポ率の表 (色の濃さ = アポ率)。架電が少ない枠は数えない */
function SlotTable({ cells, keep, minDials }: { cells: TrendData['cells']; keep: (o: string) => boolean; minDials: number }) {
  const m = group(cells, keep, (d, h) => (WEEKDAYS.includes(wdOf(d)) && HOURS.includes(h) ? `${String(wdOf(d))}-${String(h)}` : null));
  const total = [...m.values()].reduce((a, s) => ({ out: 0, dial: a.dial + s.dial, apo: a.apo + s.apo }), zero());
  const avg = pct(total) ?? 0;
  const slots = [...m.entries()].map(([k, s]) => { const [w, h] = k.split('-').map(Number); return { w: w ?? 0, h: h ?? 0, s }; }).filter(x => x.s.dial >= minDials);
  const best = [...slots].sort((a, b) => (pct(b.s) ?? 0) - (pct(a.s) ?? 0)).slice(0, 5);
  const worst = [...slots].sort((a, b) => (pct(a.s) ?? 0) - (pct(b.s) ?? 0)).slice(0, 5);
  const cellStyle = (s: Sum | undefined) => {
    if (s === undefined || s.dial < minDials) return { color: '#475569' };
    const r = (pct(s) ?? 0) / Math.max(avg * 2, 0.01);
    const a = Math.min(1, Math.abs(r - 0.5) * 1.6);
    return { background: r >= 0.5 ? `rgba(86,180,233,${String(a * 0.5)})` : `rgba(230,159,0,${String(a * 0.45)})` };
  };
  const row = (x: { w: number; h: number; s: Sum }) => (
    <tr key={`${String(x.w)}-${String(x.h)}`}>
      <td>{WD[x.w]}曜 {x.h}時台</td>
      <td style={{ textAlign: 'right' }}>{fmtP(pct(x.s))}</td>
      <td style={{ textAlign: 'right' }}>{x.s.apo}</td>
      <td style={{ textAlign: 'right' }}>{fmtN(x.s.dial)}</td>
      <td style={{ textAlign: 'right' }}>{total.dial > 0 ? `${((x.s.dial / total.dial) * 100).toFixed(1)}%` : '-'}</td>
    </tr>
  );
  return (
    <Section
      title="曜日 × 時間帯のアポ率"
      says={`青（▲）は平均（${fmtP(avg)}）より高い枠、オレンジ（▼）は低い枠。架電が ${String(minDials)} 本未満の枠は数えていません（灰色）。下の 2 つの表は、アポ率の高い枠・低い枠と、そこに回っている架電の割合です。`}
    >
      <div className="w8-table-wrap">
        <table className="w8-table w8-table-dense talk-slot-table">
          <thead><tr><th>曜日</th>{HOURS.map(h => <th key={h} style={{ textAlign: 'center' }}>{h}時</th>)}</tr></thead>
          <tbody>
            {WEEKDAYS.map(w => (
              <tr key={w}>
                <td>{WD[w]}</td>
                {HOURS.map(h => {
                  const s = m.get(`${String(w)}-${String(h)}`);
                  return (
                    <td key={h} style={{ textAlign: 'center', ...cellStyle(s) }} title={s === undefined ? '' : `アポ ${String(s.apo)} / 架電 ${fmtN(s.dial)}`}>
                      {s === undefined || s.dial < minDials ? '·' : `${(pct(s) ?? 0) >= avg ? '▲' : '▼'} ${fmtP(pct(s))}`}
                    </td>
                  );
                })}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="w8-grid-2" style={{ marginTop: 12 }}>
        <div>
          <p className="w8-section-title">アポ率の高い枠</p>
          <table className="w8-table w8-table-dense"><thead><tr><th>枠</th><th>アポ率</th><th>アポ</th><th>架電</th><th>架電の割合</th></tr></thead><tbody>{best.map(row)}</tbody></table>
        </div>
        <div>
          <p className="w8-section-title">アポ率の低い枠</p>
          <table className="w8-table w8-table-dense"><thead><tr><th>枠</th><th>アポ率</th><th>アポ</th><th>架電</th><th>架電の割合</th></tr></thead><tbody>{worst.map(row)}</tbody></table>
        </div>
      </div>
    </Section>
  );
}

function Panels({ data, series, minBucket, minSlot }: { data: TrendData; series: Series[]; minBucket: number; minSlot: number }) {
  const main = series.find(s => s.main) ?? series[0];
  if (main === undefined) return null;
  return (
    <>
      <WeeklyChart cells={data.cells} series={series} title="週ごとの架電数とアポ率" />
      <div className="w8-grid-2">
        <BucketChart
          testId="talk-trend-hour" title="時間帯ごと" cells={data.cells} series={series} minDials={minBucket}
          labels={HOURS.map(h => `${String(h)}時`)} keys={HOURS} keyOf={(_d, h) => (HOURS.includes(h) ? h : null)}
          says={m => bestSays(m, HOURS, HOURS.map(h => `${String(h)}時台`), minBucket, '時間帯')}
        />
        <BucketChart
          testId="talk-trend-weekday" title="曜日ごと" cells={data.cells} series={series} minDials={minBucket}
          labels={WEEKDAYS.map(w => `${String(WD[w])}曜`)} keys={WEEKDAYS} keyOf={d => (WEEKDAYS.includes(wdOf(d)) ? wdOf(d) : null)}
          says={m => bestSays(m, WEEKDAYS, WEEKDAYS.map(w => `${String(WD[w])}曜`), minBucket, '曜日')}
        />
        <BucketChart
          testId="talk-trend-month" title="月の中の位置（月初・中旬・月末）" cells={data.cells} series={series} minDials={minBucket}
          labels={MONTH_PARTS.map(p => p[0])} keys={[0, 1, 2]} keyOf={d => { const i = MONTH_PARTS.findIndex(p => p[1](Number(d.slice(8, 10)))); return i < 0 ? null : i; }}
          says={m => bestSays(m, [0, 1, 2], MONTH_PARTS.map(p => p[0]), minBucket, '時期')}
        />
      </div>
      <SlotTable cells={data.cells} keep={main.keep} minDials={minSlot} />
    </>
  );
}

const NOTE = (data: TrendData) => (
  <details className="talk-more">
    <summary>数え方</summary>
    <p className="w8-subtle">
      期間は {data.from} 〜 {data.to}（日本時間）。架電数は Zoom の発信のうちつながったもの（営業KPI の「架電数」と同じ）。アポ率 = アポ数 ÷ 架電数。
      アポの日は、アポ日確定に入った日です（人ごとの表のアポ数と同じ）。アポの時間帯は、アポを取った電話が決まっている取引ではその電話の時刻、まだ決まっていない取引ではアポ日確定に入った時刻です（昼や終業前にまとめてステージを移す人がいるので、電話の時刻を優先しています）。
      グラフのアポ率は、架電が少ない区切りでは出していません。
    </p>
  </details>
);

// ------------------------------------------------------------ 全員のタブ

export function TalkTrendTab({ team, from, to }: { team: string; from: string; to: string }) {
  const { data, failed } = useTrendData(from, to);
  if (failed) return <p className="w8-alert" role="alert">傾向の数字を読めませんでした。</p>;
  if (data === null) return <p className="w8-subtle" role="status">読み込み中…</p>;
  const teamOf = new Map(data.people.map(p => [p.id, p.team]));
  const teams = [...new Set(data.people.map(p => p.team).filter((t): t is string => t !== null))].sort();
  const inScope = (o: string) => (team === '' ? teamOf.get(o) != null : teamOf.get(o) === team);
  const series: Series[] = [
    { name: team === '' ? '全体' : team, keep: inScope, color: C.apo, main: true },
    ...(team === '' ? teams.map((t, i) => ({ name: t, keep: (o: string) => teamOf.get(o) === t, color: PEERS[i % PEERS.length]?.color ?? C.team, symbol: PEERS[i % PEERS.length]?.symbol, dashed: true })) : []),
  ];
  return (
    <div className="talk-viz" data-testid="talk-trend">
      <p className="w8-subtle">{data.from} 〜 {data.to} の架電とアポを、週・時間帯・曜日・月の中の位置で分けています（上の期間とチームの絞り込みが効きます。週・月の中の位置は、期間を長くすると比べやすくなります）。どこに架電を寄せるとアポが取れやすいかを見るためのものです。</p>
      <Pending data={data} />
      {!data.dials_pending && <Panels data={data} series={series} minBucket={500} minSlot={300} />}
      {NOTE(data)}
    </div>
  );
}

// ------------------------------------------------------------ 人を開いたとき

export function TalkPersonTrend({ ownerId, from, to, peers, show }: { ownerId: string; from: string; to: string; peers: string[]; show: 'compare' | 'trend' }) {
  const { data, failed } = useTrendData(from, to);
  if (failed) return <p className="w8-alert" role="alert">傾向の数字を読めませんでした。</p>;
  if (data === null) return <p className="w8-subtle" role="status">読み込み中…</p>;
  const me = data.people.find(p => p.id === ownerId);
  if (me === undefined) return <p className="w8-subtle">この人の架電の記録が {data.from} 〜 {data.to} にありません。</p>;
  const teamOf = new Map(data.people.map(p => [p.id, p.team]));
  const series: Series[] = [
    { name: me.name, keep: o => o === ownerId, color: C.me, main: true },
    { name: `チーム（${me.team ?? 'なし'}）`, keep: o => teamOf.get(o) === me.team && me.team !== null, color: C.team, dashed: true },
    ...peers.map((id, i) => ({ name: data.people.find(p => p.id === id)?.name ?? id, keep: (o: string) => o === id, color: PEERS[i % PEERS.length]?.color ?? C.apo, symbol: PEERS[i % PEERS.length]?.symbol })),
  ];
  return (
    <div className="talk-viz" data-testid="talk-person-trend">
      {show === 'trend' && <Pending data={data} />}
      {show === 'compare' && <TalkPeerScores ownerId={ownerId} peers={peers} from={from} to={to} />}
      {show === 'trend' && !data.dials_pending && <Panels data={data} series={series} minBucket={100} minSlot={60} />}
      {show === 'trend' && NOTE(data)}
    </div>
  );
}
