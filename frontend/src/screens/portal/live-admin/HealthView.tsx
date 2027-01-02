// 顧客の利用状況（ヘルススコア）。社内だけに出し、顧客には見せない。
// 点数の付け方は仮（src/portal/health.rs の RULES）。危ない顧客が上に来る。
import type { PortalAdminStatus } from '../../../generated/PortalAdminStatus';
import type { PortalCustomerHealth } from '../../../generated/PortalCustomerHealth';
import type { PortalHealthList } from '../../../generated/PortalHealthList';
import { Badge, formatShortDateTime } from '../ui/kit';
import { API } from './api';
import { Link, LoadError, Loading, Page, TD, TH, Table, useGet } from './parts';

const BAND: Record<string, { label: string; tone: 'ok' | 'warn' | 'danger' | 'neutral' | 'info' }> = {
  good: { label: '良い', tone: 'ok' },
  watch: { label: '注意', tone: 'warn' },
  risk: { label: '危ない', tone: 'danger' },
  not_started: { label: '未開始', tone: 'info' },
  sheet_only: { label: 'シートだけ', tone: 'neutral' },
};

function ScoreBar({ score }: { score: number | null }) {
  if (score === null) return <span className="text-pt-faint">—</span>;
  return (
    <span className="inline-flex items-center gap-2">
      <span className="pt-num w-7 text-right font-medium">{score}</span>
      <span className="h-1.5 w-20 rounded-full bg-pt-sunken" aria-hidden="true">
        <span className="block h-1.5 rounded-full bg-pt-primary" style={{ width: `${String(score)}%` }} />
      </span>
    </span>
  );
}

function Counts({ list }: { list: PortalCustomerHealth[] }) {
  const n = (b: string) => list.filter((c) => c.band === b).length;
  return (
    <div className="mb-4 flex flex-wrap gap-x-6 gap-y-1 text-[13px]">
      {(['risk', 'watch', 'good', 'not_started', 'sheet_only'] as const).map((b) => (
        <span key={b} className="inline-flex items-center gap-1.5">
          <Badge tone={BAND[b]?.tone ?? 'neutral'}>{BAND[b]?.label}</Badge>
          <span className="pt-num">{n(b)} 社</span>
        </span>
      ))}
    </div>
  );
}

export function HealthView({ status }: { status: PortalAdminStatus | null }) {
  const [load] = useGet<PortalHealthList>(`${API}/health`);
  return (
    <Page current="health" title="利用状況" status={status}>
      <p className="mb-3 text-xs text-pt-muted">
        顧客が画面をどれくらい使っているかを点数にしたものです（社内だけ。顧客には出しません）。点数の付け方は仮です。
      </p>
      {load.state === 'loading' && <Loading />}
      {load.state === 'error' && <LoadError message={load.message} />}
      {load.state === 'ok' && (
        <>
          <Counts list={load.data.customers} />
          <Table minWidth={980}>
            <thead>
              <tr>
                <th className={TH}>顧客</th>
                <th className={TH}>区分</th>
                <th className={TH}>点数</th>
                <th className={TH}>最後のログイン</th>
                <th className={TH}>ログインした日</th>
                <th className={TH}>使った人</th>
                <th className={TH}>一覧を開いた</th>
                <th className={TH}>点が下がった理由</th>
              </tr>
            </thead>
            <tbody>
              {load.data.customers.map((c) => (
                <tr key={c.customer_id}>
                  <td className={TD + ' min-w-[140px]'}><Link to={{ view: 'customer', id: c.customer_id }}>{c.name}</Link></td>
                  <td className={TD}><Badge tone={BAND[c.band]?.tone ?? 'neutral'}>{BAND[c.band]?.label ?? c.band}</Badge></td>
                  <td className={TD}><ScoreBar score={c.score} /></td>
                  <td className={TD + ' pt-num whitespace-nowrap text-pt-muted'}>
                    {c.last_login_at === null ? '—' : `${formatShortDateTime(c.last_login_at)}（${String(c.days_since_login ?? 0)} 日前）`}
                  </td>
                  <td className={TD + ' pt-num whitespace-nowrap'}>{c.login_days} 日</td>
                  <td className={TD + ' pt-num whitespace-nowrap'}>{c.active_users} / {c.active_accounts} 人</td>
                  <td className={TD + ' pt-num whitespace-nowrap'}>{c.views} 回</td>
                  <td className={TD + ' text-xs text-pt-muted'}>{c.reasons.join('・')}</td>
                </tr>
              ))}
              {load.data.customers.length === 0 && <tr><td colSpan={8} className="px-3 py-8 text-center text-pt-muted">まだ顧客が登録されていません</td></tr>}
            </tbody>
          </Table>
          <details className="mt-4 text-xs text-pt-muted">
            <summary className="cursor-pointer">点数の付け方（仮）</summary>
            <ul className="mt-2 list-disc space-y-0.5 pl-5">
              <li>直近 {load.data.window_days} 日で数えます。100 点満点。</li>
              <li>ログインした日数 40 点（8 日で満点。顧客の誰か 1 人でもログインした日を数える）</li>
              <li>最後のログイン 30 点（3 日以内は満点、7 日以内 20 点、14 日以内 10 点、それより前は 0 点）</li>
              <li>アカウントのうち期間内にログインした人の割合 20 点</li>
              <li>応募者の一覧を開いた記録がある 10 点（社内用シートの「利用の記録」から数えます。同じ人・同じシートは 30 分に 1 回まで）</li>
              <li>70 点以上は「良い」、40〜69 点は「注意」、39 点以下は「危ない」。アカウントが無い・一度もログインしていない顧客は「未開始」。</li>
            </ul>
          </details>
        </>
      )}
    </Page>
  );
}
