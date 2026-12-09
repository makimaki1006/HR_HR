// 採用のダッシュボード（ログイン後の最初の画面）。表示中のシートの応募者から、期間ごとの人数と進み具合を出す。
// 数え方は model.ts。応募者の名前・連絡先は出さない（人数だけ）。
import { useMemo, useState, type ReactNode } from 'react';
import type { PortalSheetRows } from '../../../../generated/PortalSheetRows';
import { cx } from '../../ui/kit';
import { breakdown, current, CURRENT_DAYS, funnel, monthly, pct, PERIODS, rangeOf, readPeople, todayNum, type Breakdown, type Funnel, type PeriodKey } from './model';

const STEPS: { key: keyof Funnel; label: string; from?: keyof Funnel; fromLabel?: string }[] = [
  { key: 'applied', label: '応募' },
  { key: 'interviewSet', label: '面接設定', from: 'applied', fromLabel: '応募から' },
  { key: 'interviewed', label: '面接実施', from: 'interviewSet', fromLabel: '設定から' },
  { key: 'offered', label: '内定', from: 'interviewed', fromLabel: '面接から' },
  { key: 'hired', label: '採用', from: 'offered', fromLabel: '内定から' },
];

const fmtPct = (v: number | null): string => (v === null ? '—' : `${v.toFixed(v >= 10 || v === 0 ? 0 : 1)}%`);

function Card({ title, children, className }: { title: string; children: ReactNode; className?: string }) {
  return (
    <section className={cx('rounded-lg border border-pt-line bg-pt-surface p-4 shadow-pt-card', className)}>
      <h2 className="mb-3 text-[13px] font-semibold text-pt-ink">{title}</h2>
      {children}
    </section>
  );
}

function Delta({ now, before }: { now: number; before: number | null }) {
  if (before === null) return null;
  const d = now - before;
  return (
    <span className={cx('pt-num text-[11px]', d > 0 ? 'text-pt-ok' : d < 0 ? 'text-pt-danger' : 'text-pt-faint')}>
      前の期間 {before}（{d > 0 ? `+${String(d)}` : String(d)}）
    </span>
  );
}

function Kpis({ cur, prev }: { cur: Funnel; prev: Funnel | null }) {
  return (
    <div className="grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-5">
      {STEPS.map((s) => (
        <div key={s.key} className="rounded-lg border border-pt-line bg-pt-surface px-4 py-3 shadow-pt-card">
          <p className="text-xs text-pt-muted">{s.label}</p>
          <p className="pt-num mt-0.5 text-[26px] leading-tight font-semibold text-pt-ink">{cur[s.key]}<span className="ml-0.5 text-[13px] font-normal text-pt-muted">人</span></p>
          <div className="mt-1 flex flex-col gap-0.5">
            {s.from && <span className="pt-num text-[11px] text-pt-muted">{s.fromLabel} {fmtPct(pct(cur[s.key], cur[s.from]))}</span>}
            <Delta now={cur[s.key]} before={prev ? prev[s.key] : null} />
          </div>
        </div>
      ))}
    </div>
  );
}

/** 応募を 100 とした横棒。どこで人数が減っているかを見る */
function FunnelBars({ f }: { f: Funnel }) {
  const max = Math.max(f.applied, 1);
  return (
    <div className="flex flex-col gap-2">
      {STEPS.map((s) => (
        <div key={s.key} className="grid grid-cols-[72px_1fr_88px] items-center gap-2 text-[13px]">
          <span className="text-pt-muted">{s.label}</span>
          <span className="h-5 rounded-sm bg-pt-sunken">
            <span className="block h-5 rounded-sm bg-pt-primary" style={{ width: `${String(Math.max((f[s.key] / max) * 100, f[s.key] > 0 ? 1.5 : 0))}%` }} />
          </span>
          <span className="pt-num text-right">{f[s.key]} 人 <span className="text-[11px] text-pt-faint">{fmtPct(pct(f[s.key], f.applied))}</span></span>
        </div>
      ))}
    </div>
  );
}

function MonthlyChart({ points }: { points: ReturnType<typeof monthly> }) {
  const max = Math.max(1, ...points.map((p) => p.applied));
  return (
    <div>
      <div className="flex h-[150px] items-end gap-1.5 border-b border-pt-line pb-px" role="img" aria-label="月ごとの応募・面接・採用の人数">
        {points.map((p) => (
          <div key={p.label} className="flex h-full flex-1 flex-col items-center justify-end" title={`${p.label} 応募 ${String(p.applied)} / 面接 ${String(p.interviewed)} / 採用 ${String(p.hired)}`}>
            <span className="pt-num mb-0.5 text-[10px] text-pt-muted">{p.applied > 0 ? p.applied : ''}</span>
            <div className="relative w-full max-w-[28px] rounded-t-sm bg-pt-primary-soft" style={{ height: `${String((p.applied / max) * 100)}%` }}>
              <div className="absolute inset-x-0 bottom-0 rounded-t-sm bg-pt-primary/60" style={{ height: `${String(p.applied === 0 ? 0 : (p.interviewed / p.applied) * 100)}%` }} />
              <div className="absolute inset-x-0 bottom-0 rounded-t-sm bg-pt-ok" style={{ height: `${String(p.applied === 0 ? 0 : (p.hired / p.applied) * 100)}%` }} />
            </div>
          </div>
        ))}
      </div>
      <div className="mt-1 flex gap-1.5">
        {points.map((p) => <span key={p.label} className="flex-1 text-center text-[10px] whitespace-nowrap text-pt-faint">{p.label}</span>)}
      </div>
      <div className="mt-2 flex flex-wrap gap-x-4 text-[11px] text-pt-muted">
        <span className="inline-flex items-center gap-1"><span className="size-2.5 rounded-sm bg-pt-primary-soft" />応募</span>
        <span className="inline-flex items-center gap-1"><span className="size-2.5 rounded-sm bg-pt-primary/60" />うち面接</span>
        <span className="inline-flex items-center gap-1"><span className="size-2.5 rounded-sm bg-pt-ok" />うち採用</span>
      </div>
    </div>
  );
}

function BreakdownTable({ rows }: { rows: Breakdown[] }) {
  const max = Math.max(1, ...rows.map((r) => r.applied));
  return (
    <table className="w-full text-[13px]">
      <thead>
        <tr className="text-left text-[11px] text-pt-muted">
          <th className="pb-1 font-medium">名前</th>
          <th className="pb-1 font-medium">応募</th>
          <th className="pb-1 text-right font-medium">面接</th>
          <th className="pb-1 text-right font-medium">採用</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((r) => (
          <tr key={r.key} className="border-t border-pt-line">
            <td className="max-w-[160px] truncate py-1.5 pr-2" title={r.key}>{r.key}</td>
            <td className="py-1.5 pr-2">
              <span className="flex items-center gap-1.5">
                <span className="h-2 rounded-sm bg-pt-primary" style={{ width: `${String((r.applied / max) * 80)}px` }} />
                <span className="pt-num">{r.applied}</span>
              </span>
            </td>
            <td className="pt-num py-1.5 text-right">{r.interviewed}</td>
            <td className="pt-num py-1.5 text-right">{r.hired}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function NowTile({ label, value, note }: { label: string; value: number; note: string }) {
  return (
    <div className="rounded-md bg-pt-bg px-3 py-2.5">
      <p className="text-xs text-pt-muted">{label}</p>
      <p className="pt-num text-[20px] font-semibold text-pt-ink">{value}<span className="ml-0.5 text-[12px] font-normal text-pt-muted">人</span></p>
      <p className="text-[11px] text-pt-faint">{note}</p>
    </div>
  );
}

export function DashboardView({ data, onShowList }: { data: PortalSheetRows; onShowList: () => void }) {
  const today = useMemo(() => todayNum(), []);
  const [period, setPeriod] = useState<PeriodKey>('3_months');
  const { people, cols } = useMemo(() => readPeople(data, today), [data, today]);
  const hasDate = cols.received !== undefined;
  const key: PeriodKey = hasDate ? period : 'all';
  const { cur, prev } = rangeOf(key, today);
  const f = funnel(people, cur);
  const pf = prev ? funnel(people, prev) : null;
  const now = current(people, today);
  const months = hasDate ? monthly(people, today) : [];
  const media = cols.media !== undefined ? breakdown(people, cur, 'media') : [];
  const jobs = cols.job !== undefined ? breakdown(people, cur, 'job') : [];
  const unread = cols.status === undefined ? 0 : people.filter((p) => p.status !== '' && p.stage === null).length;
  const noDate = hasDate ? people.filter((p) => p.received === null).length : 0;

  if (data.applicants.length === 0) {
    return <p className="rounded-lg border border-pt-line bg-pt-surface px-4 py-12 text-center text-[13px] text-pt-muted">まだ応募者はいません。応募が入ると、ここに人数と進み具合が出ます。</p>;
  }

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        <div className="inline-flex flex-wrap gap-0.5 rounded-md bg-pt-sunken p-0.5" role="tablist" aria-label="期間">
          {PERIODS.map((p) => (
            <button
              key={p.key}
              type="button"
              role="tab"
              aria-selected={key === p.key}
              disabled={!hasDate && p.key !== 'all'}
              onClick={() => { setPeriod(p.key); }}
              className={cx('h-8 rounded px-3 text-[13px] whitespace-nowrap disabled:opacity-40', key === p.key ? 'bg-pt-surface font-medium text-pt-ink shadow-pt-card' : 'text-pt-muted hover:text-pt-ink')}
            >
              {p.label}
            </button>
          ))}
        </div>
        <span className="text-xs text-pt-faint">応募日で数えています</span>
      </div>

      <Kpis cur={f} prev={pf} />

      <div className="grid gap-4 lg:grid-cols-2">
        <Card title="応募から採用まで">
          <FunnelBars f={f} />
          <p className="mt-3 text-[11px] text-pt-faint">右の % は応募を 100 としたときの割合です。</p>
        </Card>
        <Card title={`いまの状況（直近 ${String(CURRENT_DAYS)} 日の応募）`}>
          <div className="grid grid-cols-2 gap-2">
            <NowTile label="選考中" value={now.inProgress} note="まだ結果が出ていない方" />
            <NowTile label="連絡待ち" value={now.waiting} note="状況が未対応・連絡待ちの方" />
            <NowTile label="これから 7 日の面接" value={now.upcoming} note="面接日が今日から 7 日以内" />
            <NowTile label="内定のお返事待ち" value={now.offers} note="内定・承諾待ちの方" />
          </div>
          <button type="button" onClick={onShowList} className="mt-3 text-[13px] font-medium text-pt-primary hover:underline">応募者の一覧を見る</button>
        </Card>
      </div>

      {months.length > 0 && (
        <Card title="月ごとの推移（直近 12 か月）">
          <MonthlyChart points={months} />
        </Card>
      )}

      {(media.length > 0 || jobs.length > 0) && (
        <div className="grid gap-4 lg:grid-cols-2">
          {media.length > 0 && <Card title="媒体別"><BreakdownTable rows={media} /></Card>}
          {jobs.length > 0 && <Card title="職種別"><BreakdownTable rows={jobs} /></Card>}
        </div>
      )}

      <details className="text-xs text-pt-muted">
        <summary className="cursor-pointer">数え方</summary>
        <ul className="mt-2 list-disc space-y-0.5 pl-5">
          <li>このシートに載っている応募者を、応募日の期間で数えています。弊社がお繋ぎした方だけが載るため、媒体の管理画面の応募数とは合わないことがあります。</li>
          <li>面接設定・面接実施・内定・採用は、その段階まで進んだ方の人数です（途中で辞退・不採用になった方も、進んだところまで数えます）。</li>
          <li>状況の欄の書き方から段階を読み取ります。面接日が入っていて今日より前なら面接実施、入社日が入っていれば採用として数えます。</li>
          <li>「前の期間」は同じ長さのひとつ前の期間です（今月は先月の同じ日まで）。</li>
          {!hasDate && <li>応募日の列が見つからないため、期間で絞れません。すべての応募者で数えています。</li>}
          {noDate > 0 && <li>応募日が読み取れない方が {noDate} 人います。期間で絞ったときは数えていません。</li>}
          {unread > 0 && <li>状況の書き方を読み取れなかった方が {unread} 人います。応募として数え、段階には入れていません。</li>}
        </ul>
      </details>
    </div>
  );
}
