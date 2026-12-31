// トークの振り返り: 人を開いたときに「比較する人」で選んだ人と、表の「数字」「アポ前」の指標を並べて比べる。
// どの行動がアポの取れている人より低いかを見る。データは期間の summary だけ。
import { useEffect, useState } from 'react';
import { apiGet } from '../../api/client';
import { EChart } from '../../components/EChart';
import type { TalkPersonRow } from '../../generated/TalkPersonRow';
import type { TalkSummaryResponse } from '../../generated/TalkSummaryResponse';
import { CV, PEERS } from './talkColors';
import { checksForTab, donePct } from './talkModel';

/** 比べる列の印 (色だけに頼らないよう、形の文字も付ける) */
export const MARKS = ['▲', '◆', '■', '●'];

interface Metric { label: string; group: '数字' | 'アポ前'; unit: '本' | '件' | '%' | '回'; digits: number; rate: boolean; get: (r: TalkPersonRow) => number | null }

function metrics(d: TalkSummaryResponse): Metric[] {
  const nums: Metric[] = [
    { label: '発信数', group: '数字', unit: '本', digits: 0, rate: false, get: r => r.outbound },
    { label: '架電数', group: '数字', unit: '本', digits: 0, rate: false, get: r => r.dials },
    { label: 'アポ数', group: '数字', unit: '件', digits: 0, rate: false, get: r => r.appointments },
    { label: 'アポ率', group: '数字', unit: '%', digits: 2, rate: true, get: r => r.appointment_rate_pct },
    { label: '担当者と話せた電話', group: '数字', unit: '本', digits: 0, rate: false, get: r => r.contacts },
    { label: '担当者と話せた割合', group: '数字', unit: '%', digits: 1, rate: true, get: r => r.contact_rate_pct },
    { label: '日程切り本数', group: '数字', unit: '本', digits: 0, rate: false, get: r => r.date_proposal_calls },
    { label: '日程切り率', group: '数字', unit: '%', digits: 1, rate: true, get: r => r.date_proposal_rate_pct },
    { label: '話せた電話1本あたりの日程切り回数', group: '数字', unit: '回', digits: 2, rate: true, get: r => r.proposals_per_contact },
  ];
  const talk: Metric[] = checksForTab(d.checks, 'talk').map(c => ({
    label: c.title, group: 'アポ前', unit: '%', digits: 0, rate: true,
    get: r => donePct(r.items.find(i => i.id === c.id)),
  }));
  return [...nums, ...talk];
}

function fmt(v: number | null, m: Metric): string {
  if (v === null) return '-';
  const s = m.digits === 0 ? Math.round(v).toLocaleString('ja-JP') : v.toFixed(m.digits);
  return m.unit === '%' ? `${s}%` : s;
}

/** チームの列: 割合はチーム全体、本数・件数は 1 人あたり (発信した人で割る) */
function teamValue(m: Metric, team: TalkPersonRow, n: number): number | null {
  const v = m.get(team);
  return v === null ? null : m.rate ? v : v / n;
}


/** レーダー: 割合の指標を、本人・比べた人・チームで重ねる。軸の最大は、その軸で出ている値のいちばん大きい値に少し余白を足したもの */
function Radar({ title, ms, rows }: { title: string; ms: Metric[]; rows: { name: string; color: string; symbol: string; dashed: boolean; vals: (number | null)[] }[] }) {
  if (ms.length < 3) return null;
  const indicator = ms.map((m, i) => {
    const top = Math.max(...rows.map(r => r.vals[i] ?? 0), 0);
    const max = m.unit === '%' && m.group === 'アポ前' ? 100 : top <= 0 ? 1 : top * 1.15;
    return { name: m.label.length > 12 ? `${m.label.slice(0, 12)}…` : m.label, max };
  });
  const option = {
    tooltip: { trigger: 'item' as const, backgroundColor: '#0f172a', borderColor: '#475569', textStyle: { color: '#e2e8f0' },
      formatter: () => {
        const head = `<tr><td></td>${rows.map(r => `<td style="padding:0 6px;color:${r.color}">${r.name}</td>`).join('')}</tr>`;
        const body = ms.map((m, i) => `<tr><td style="padding-right:8px">${m.label}</td>${rows.map(r => `<td style="padding:0 6px;text-align:right">${fmt(r.vals[i] ?? null, m)}</td>`).join('')}</tr>`).join('');
        return `<table style="font-size:12px">${head}${body}</table>`;
      } },
    legend: { textStyle: { color: '#cbd5e1' }, top: 0 },
    radar: { indicator, radius: '68%', center: ['50%', '56%'], axisName: { color: '#cbd5e1', fontSize: 11 }, splitLine: { lineStyle: { color: '#334155' } }, splitArea: { show: false }, axisLine: { lineStyle: { color: '#334155' } } },
    series: [{
      type: 'radar',
      data: rows.map(r => ({
        name: r.name, value: r.vals.map(v => v ?? 0), symbol: r.symbol, symbolSize: 7,
        lineStyle: { color: r.color, width: r.dashed ? 2 : 3, type: r.dashed ? 'dashed' : 'solid' }, itemStyle: { color: r.color },
        areaStyle: r.dashed ? undefined : { color: r.color, opacity: 0.08 },
      })),
    }],
  };
  return (
    <div>
      <h4 className="talk-radar-title">{title}</h4>
      <EChart testId="talk-peer-radar" option={option} height={420} />
    </div>
  );
}

/** 個人の画面の上に置く「比較する人」。選んだ人は各タブのグラフ・表にも出る */
export function PeerPicker({ ownerId, peers, setPeers, from, to }: { ownerId: string; peers: string[]; setPeers: (p: string[]) => void; from: string; to: string }) {
  const [d, setD] = useState<TalkSummaryResponse | null>(null);
  useEffect(() => {
    const ctl = new AbortController();
    void apiGet<TalkSummaryResponse>(`/api/crm/talk-review/summary?from=${from}&to=${to}`, { signal: ctl.signal, timeoutMs: 60_000 }).then(r => {
      if (!ctl.signal.aborted && r.ok) setD(r.data);
    });
    return () => { ctl.abort(); };
  }, [from, to]);
  const me = d?.people.find(p => p.owner_id === ownerId);
  const nameOf = (id: string) => d?.people.find(p => p.owner_id === id)?.name ?? id;
  const candidates = (d?.people ?? [])
    .filter(p => p.owner_id !== null && p.owner_id !== ownerId && (p.outbound ?? 0) >= 50)
    .sort((a, b) => (a.team === me?.team ? 0 : 1) - (b.team === me?.team ? 0 : 1) || (b.appointment_rate_pct ?? 0) - (a.appointment_rate_pct ?? 0));
  return (
    <div className="talk-bar talk-peer-bar" data-testid="talk-peer-picker">
      <span className="w8-label">比較する人（3 人まで）</span>
      {peers.map((id, i) => (
        <button key={id} type="button" className="talk-peer" onClick={() => { setPeers(peers.filter(x => x !== id)); }}>
          <span style={{ color: PEERS[i % PEERS.length]?.color }}>{MARKS[i % MARKS.length]}</span> {nameOf(id)} ×
        </button>
      ))}
      {peers.length < 3 && (
        <select value="" onChange={e => { if (e.target.value !== '') setPeers([...peers, e.target.value]); }} aria-label="比較する人を足す">
          <option value="">＋ 人を足す（アポ率の高い順）</option>
          {candidates.filter(p => p.owner_id !== null && !peers.includes(p.owner_id)).map(p => (
            <option key={p.owner_id} value={p.owner_id ?? ''}>{p.name}（{p.team ?? 'チームなし'}、アポ率 {p.appointment_rate_pct === null ? '-' : `${p.appointment_rate_pct.toFixed(2)}%`}）</option>
          ))}
        </select>
      )}
      <span className="w8-subtle">選んだ人は、下のどのタブのグラフにも重ねて出ます。</span>
    </div>
  );
}

export function TalkPeerScores({ ownerId, peers, from, to }: { ownerId: string; peers: string[]; from: string; to: string }) {
  const [d, setD] = useState<TalkSummaryResponse | null | 'failed'>(null);
  useEffect(() => {
    const ctl = new AbortController();
    void apiGet<TalkSummaryResponse>(`/api/crm/talk-review/summary?from=${from}&to=${to}`, { signal: ctl.signal, timeoutMs: 60_000 }).then(r => {
      if (!ctl.signal.aborted) setD(r.ok ? r.data : 'failed');
    });
    return () => { ctl.abort(); };
  }, [from, to]);
  if (d === null) return <p className="w8-subtle" role="status">比べる数字を読み込み中…</p>;
  if (d === 'failed') return <p className="w8-subtle">比べる数字を読めませんでした。</p>;
  const me = d.people.find(p => p.owner_id === ownerId);
  if (me === undefined) return null;
  const others = peers.map(id => d.people.find(p => p.owner_id === id)).filter((p): p is TalkPersonRow => p !== undefined);
  const team = me.team === null ? d.total : (d.team_totals.find(t => t.name === me.team) ?? d.total);
  const teamN = Math.max(1, d.people.filter(p => (me.team === null || p.team === me.team) && (p.outbound ?? 0) > 0).length);
  const ms = metrics(d);
  // アポ率がいちばん高い比べた人 (いなければチーム)
  const best = [...others].sort((a, b) => (b.appointment_rate_pct ?? -1) - (a.appointment_rate_pct ?? -1))[0];
  const ref = best !== undefined && (best.appointment_rate_pct ?? -1) > (me.appointment_rate_pct ?? -1) ? best : null;
  const gaps = ms.filter(m => m.unit === '%' && m.label !== 'アポ率').map(m => {
    const a = m.get(me);
    const b = ref === null ? teamValue(m, team, teamN) : m.get(ref);
    return { m, gap: a === null || b === null ? null : b - a };
  }).filter((g): g is { m: Metric; gap: number } => g.gap !== null && g.gap >= 5).sort((x, y) => y.gap - x.gap).slice(0, 3);
  const refName = ref === null ? 'チーム' : ref.name;
  const apoM = ms.find(m => m.label === 'アポ率');
  const says = gaps.length === 0
    ? `${refName}と比べて、5 ポイント以上低い割合の項目はありません。`
    : `アポ率の高い${refName}（${apoM === undefined ? '-' : fmt(ref === null ? team.appointment_rate_pct : ref.appointment_rate_pct, apoM)}）と比べて、差が大きいのは ${gaps.map(g => `${g.m.label.startsWith('「') ? g.m.label : `「${g.m.label}」`}（${g.gap.toFixed(0)} ポイント低い）`).join('、')}。`;
  const radarRows = [
    { name: me.name, color: CV.blue, symbol: 'circle', dashed: false, p: me as TalkPersonRow | null },
    ...others.map((p, i) => ({ name: p.name, color: PEERS[i % PEERS.length]?.color ?? CV.orange, symbol: PEERS[i % PEERS.length]?.symbol ?? 'triangle', dashed: false, p })),
  ];
  const radarFor = (list: Metric[]) => [
    ...radarRows.map(r => ({ name: r.name, color: r.color, symbol: r.symbol, dashed: r.dashed, vals: list.map(m => (r.p === null ? null : m.get(r.p))) })),
    { name: `チーム（${me.team ?? 'なし'}）`, color: CV.grey, symbol: 'emptyCircle', dashed: true, vals: list.map(m => teamValue(m, team, teamN)) },
  ];
  const numRates = ms.filter(m => m.group === '数字' && m.rate);
  const talkRates = ms.filter(m => m.group === 'アポ前');
  return (
    <section className="w8-card talk-viz-card" data-testid="talk-peer-scores">
      <h3 className="w8-section-title">比較する人との指標（{from === to ? from : `${from} 〜 ${to}`}）</h3>
      <p className="talk-viz-says">{others.length === 0 ? '上の「比較する人」で人を選ぶと、ここに重ねて出ます。いまはチームと比べています。' : says}</p>
      <div className="w8-grid-2">
        <Radar title="数字（割合）" ms={numRates} rows={radarFor(numRates)} />
        <Radar title="アポ前（トークの項目のできた割合）" ms={talkRates} rows={radarFor(talkRates)} />
      </div>
      <p className="w8-subtle">外側ほど良い値です。数字の軸は、その軸でいちばん大きい値を外周の目安にしています（軸ごとに目盛りが違います）。トークの項目は外周が 100% です。点線がチーム。</p>
      <details className="talk-more">
        <summary>数字の表で見る</summary>
      <div className="w8-table-wrap">
        <table className="w8-table w8-table-dense talk-peer-table">
          <thead>
            <tr>
              <th>指標</th>
              <th className="w8-right"><span style={{ color: CV.blue }}>●</span> {me.name}</th>
              {others.map((p, i) => <th key={p.owner_id} className="w8-right"><span style={{ color: PEERS[i % PEERS.length]?.color }}>{MARKS[i % MARKS.length]}</span> {p.name}</th>)}
              <th className="w8-right">チーム（{me.team ?? 'なし'}、本数は1人あたり）</th>
            </tr>
          </thead>
          <tbody>
            {ms.map((m, mi) => {
              const mine = m.get(me);
              const vals = others.map(p => m.get(p));
              const top = Math.max(...vals.filter((v): v is number => v !== null), -Infinity);
              const behind = mine !== null && vals.some(v => v !== null) && top - mine >= (m.unit === '%' ? 5 : m.rate ? 0.1 : Math.max(1, top * 0.1));
              const head = mi === 0 || ms[mi - 1]?.group !== m.group ? <tr className="talk-peer-group"><td colSpan={3 + others.length}>{m.group === '数字' ? '数字' : 'アポ前（トークの項目のできた割合）'}</td></tr> : null;
              return [
                head,
                <tr key={m.label}>
                  <td>{m.label}</td>
                  <td className={`w8-right ${behind ? 'talk-diff-bad' : ''}`}>{fmt(mine, m)}{behind ? ' ▼' : ''}</td>
                  {vals.map((v, i) => <td key={others[i]?.owner_id ?? i} className={`w8-right ${v !== null && v === top && mine !== null && v > mine ? 'talk-diff-good' : ''}`}>{fmt(v, m)}</td>)}
                  <td className="w8-right w8-muted">{fmt(teamValue(m, team, teamN), m)}</td>
                </tr>,
              ];
            })}
          </tbody>
        </table>
      </div>
      <p className="w8-subtle">▼ は比べた人のいちばん良い値より低い指標（割合は 5 ポイント以上）。青の数字はその行でいちばん良い比べた人。本数・件数は人の量の違いも入るので、割合の行を主に見てください。</p>
      </details>
    </section>
  );
}

/** グループのタブのレーダー: 見る対象 (青の実線) と、比べる行 (チーム・表の全員) を重ねる。割合の指標だけ */
export function GroupRadars({ d, rows }: { d: TalkSummaryResponse; rows: { name: string; row: TalkPersonRow; main: boolean }[] }) {
  const ms = metrics(d);
  const numRates = ms.filter(m => m.group === '数字' && m.rate);
  const talkRates = ms.filter(m => m.group === 'アポ前');
  const styled = rows.map((r, ri) => {
    if (r.main) return { name: r.name, color: CV.blue, symbol: 'circle', dashed: false, row: r.row };
    const peerI = rows.slice(0, ri).filter(x => !x.main).length;
    const p = PEERS[peerI % PEERS.length];
    return { name: r.name, color: p?.color ?? CV.grey, symbol: p?.symbol ?? 'emptyCircle', dashed: true, row: r.row };
  });
  const radarFor = (list: Metric[]) => styled.map(r => ({ name: r.name, color: r.color, symbol: r.symbol, dashed: r.dashed, vals: list.map(m => m.get(r.row)) }));
  return (
    <section className="w8-card talk-viz-card" data-testid="talk-group-radar">
      <h3 className="w8-section-title">指標のレーダー</h3>
      <div className="w8-grid-2">
        <Radar title="数字（割合）" ms={numRates} rows={radarFor(numRates)} />
        <Radar title="アポ前（トークの項目のできた割合）" ms={talkRates} rows={radarFor(talkRates)} />
      </div>
      <p className="w8-subtle">外側ほど良い値です。数字の軸は、その軸でいちばん大きい値を外周の目安にしています（軸ごとに目盛りが違います）。トークの項目は外周が 100% です。実線が見る対象、点線が比べる相手。点にマウスを当てると全員の値が出ます。</p>
    </section>
  );
}
