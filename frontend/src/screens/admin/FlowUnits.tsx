// 担当の対応表の画面 (/app/admin?view=flow-roles) の下に出す「ユニットの人」。オーナーと管理者だけ。
// 候補は HubSpot のチームの名前。「確かめる」を押した人だけが保存され、ほかの部品に使われる。
import { useCallback, useEffect, useState } from 'react';
import { ApiHttpError, AuthRequiredError, apiGet, apiPut, type ApiError } from '../../api/client';
import type { FlowUnitChange } from '../../generated/FlowUnitChange';
import type { FlowUnitsResponse } from '../../generated/FlowUnitsResponse';
import type { FlowUnitsSave } from '../../generated/FlowUnitsSave';
import { redirectToLogin } from '../../shell/navigation';

const UNITS_PATH = '/api/flow/units';

/** 架空の見本 (画面を偽のデータで確かめるため。保存はしない) */
export const UNITS_FIXTURE: FlowUnitsResponse = {
  version: 't1',
  people: [
    { email: 'moved@example.com', name: '架空 四郎', teams: ['架空チーム B'], unit: '第1ユニット', recheck: '確かめた後に HubSpot のチームが変わりました。確かめ直してください', decided_by: 'admin@example.com', decided_at: '2026-12-20T10:00:00+09:00' },
    { email: 'a@example.com', name: '架空 一郎', teams: ['架空チーム A'], unit: '第1ユニット', recheck: '', decided_by: 'admin@example.com', decided_at: '2026-12-20T10:00:00+09:00' },
    { email: 'b@example.com', name: '架空 二郎', teams: ['架空チーム A'], unit: '', recheck: '', decided_by: '', decided_at: '' },
    { email: 'c@example.com', name: '架空 三郎', teams: ['架空チーム A', '架空チーム B'], unit: '', recheck: '', decided_by: '', decided_at: '' },
    { email: 'd@example.com', name: '架空 五郎', teams: [], unit: '', recheck: '', decided_by: '', decided_at: '' },
  ],
  units: [{ unit: '第1ユニット', lead: '', members: 1, rechecks: 1, note: 'ユニット長が確かまっていません' }],
  problems: [],
};

function errorText(e: ApiError): string {
  if (e instanceof ApiHttpError) {
    const message = (e.body as { message?: unknown } | undefined)?.message;
    if (typeof message === 'string' && message !== '') return message;
  }
  return '結果を確かめられませんでした。画面を開き直して、いまの一覧を見てください';
}

interface ViewProps {
  data: FlowUnitsResponse;
  busy: boolean;
  message: string;
  error: string;
  onSave: (changes: FlowUnitChange[]) => void;
  onRefresh?: () => void;
}

export function UnitsView({ data, busy, message, error, onSave, onRefresh }: ViewProps) {
  const [team, setTeam] = useState('');
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [unit, setUnit] = useState('');
  const teams = [...new Set(data.people.flatMap((p) => p.teams))].sort();
  const shown = data.people.filter((p) => team === '' || p.teams.includes(team));
  // 絞り込みで見えなくなった人は、選んでいても変えない
  const chosen = shown.filter((p) => picked.has(p.email));
  const recheck = data.people.filter((p) => p.recheck !== '').length;
  const save = (value: string): void => {
    onSave(chosen.map((p) => ({ email: p.email, unit: value })));
  };
  const toggle = (email: string): void => {
    const next = new Set(picked);
    if (!next.delete(email)) next.add(email);
    setPicked(next);
  };
  return (
    <section data-testid="flow-units">
      <h2 className="w8-h2">ユニットの人</h2>
      <p className="w8-subtle">
        朝の知らせや 1on1 の材料で使うのは、「確かめる」を押した人だけです。1 人は 1 つのユニットにだけ入ります。
      </p>
      <p className="w8-xs w8-muted">
        ユニットの名前は、上の「ユニット長」に入れたユニットと同じ文字にしてください。HubSpot のチームの名前がユニットと同じとは限りません。
      </p>
      {data.problems.map((p) => (
        <p key={p} role="alert" className="w8-alert">
          {p}
        </p>
      ))}
      {error !== '' ? (
        <p role="alert" className="w8-alert w8-alert-red" data-testid="flow-units-error">
          {error}
        </p>
      ) : null}
      {message !== '' ? (
        <p role="status" className="w8-flash">
          {message}
        </p>
      ) : null}
      {recheck > 0 ? (
        <p className="w8-alert" data-testid="flow-units-recheck">
          確かめ直してほしい人が {recheck} 人います（表の先頭に出しています）。直すまでは、どのユニットにも入れません。ほかの画面には「確かめ直しが何人」とだけ出ます。
        </p>
      ) : null}

      {data.units.length === 0 ? (
        <p className="w8-empty">まだ確かめたユニットはありません。</p>
      ) : (
        <div className="w8-table-wrap">
          <table className="w8-table w8-table-dense" data-testid="flow-units-summary">
            <thead>
              <tr>
                <th>ユニット</th>
                <th>ユニット長</th>
                <th className="w8-right">人数</th>
                <th>気を付けること</th>
              </tr>
            </thead>
            <tbody>
              {data.units.map((u) => (
                <tr key={u.unit}>
                  <td>{u.unit}</td>
                  <td>{u.lead === '' ? '-' : u.lead}</td>
                  <td className="w8-right">
                    {u.members}
                    {u.rechecks > 0 ? <div className="w8-xs">ほかに確かめ直し {u.rechecks}</div> : null}
                  </td>
                  <td className="w8-xs">{u.note}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <div className="w8-form">
        <label>
          <span>HubSpot のチームで絞る</span>
          <select
            value={team}
            onChange={(e) => {
              setTeam(e.target.value);
              // チームを選んだら、その名前を候補として入れておく (直せる)
              if (unit === '' || unit === team) setUnit(e.target.value);
            }}
          >
            <option value="">全員</option>
            {teams.map((t) => (
              <option key={t} value={t}>
                {t}
              </option>
            ))}
          </select>
        </label>
        <label>
          <span>ユニットの名前</span>
          <input
            type="text"
            list="flow-unit-names"
            maxLength={40}
            value={unit}
            onChange={(e) => { setUnit(e.target.value); }}
          />
          <datalist id="flow-unit-names">
            {[...new Set([...data.units.map((u) => u.unit), ...teams])].map((n) => (
              <option key={n} value={n} />
            ))}
          </datalist>
        </label>
        <button
          type="button"
          className="w8-button"
          disabled={busy || chosen.length === 0 || unit.trim() === ''}
          onClick={() => { save(unit.trim()); }}
        >
          選んだ {chosen.length} 人をこのユニットで確かめる
        </button>{' '}
        <button
          type="button"
          className="w8-button"
          disabled={busy || !chosen.some((p) => p.unit !== '')}
          onClick={() => { save(''); }}
        >
          選んだ人の確かめを外す
        </button>{' '}
        {onRefresh ? (
          <button type="button" className="w8-button" disabled={busy} onClick={onRefresh}>
            HubSpot のチームを読み直す
          </button>
        ) : null}
      </div>

      {shown.length === 0 ? (
        <p className="w8-empty">出せる人がいません。</p>
      ) : (
        <div className="w8-table-wrap">
          <table className="w8-table w8-table-dense" data-testid="flow-units-people">
            <thead>
              <tr>
                <th>
                  <input
                    type="checkbox"
                    aria-label="出ている人を全部選ぶ"
                    checked={chosen.length === shown.length}
                    onChange={() => {
                      setPicked(chosen.length === shown.length ? new Set() : new Set(shown.map((p) => p.email)));
                    }}
                  />
                </th>
                <th>人</th>
                <th>HubSpot のチーム（候補）</th>
                <th>確かめたユニット</th>
              </tr>
            </thead>
            <tbody>
              {shown.map((p) => (
                <tr key={p.email}>
                  <td>
                    <input
                      type="checkbox"
                      aria-label={`${p.name === '' ? p.email : p.name} を選ぶ`}
                      checked={picked.has(p.email)}
                      onChange={() => { toggle(p.email); }}
                    />
                  </td>
                  <td>
                    {p.name === '' ? '-' : p.name}
                    <div className="w8-xs w8-muted">{p.email}</div>
                  </td>
                  <td>{p.teams.length === 0 ? '-' : p.teams.join('・')}</td>
                  <td>
                    {p.unit === '' ? <span className="w8-muted">分からない（まだ確かめていません）</span> : p.unit}
                    {p.recheck !== '' ? (
                      <div className="w8-xs">
                        <span className="w8-badge">確かめ直し</span> {p.recheck}
                      </div>
                    ) : null}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}

function LiveUnits() {
  const [data, setData] = useState<FlowUnitsResponse | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const [error, setError] = useState('');
  // 保存・読み直しの後は、選んだ人を空に戻す
  const [round, setRound] = useState(0);

  const load = useCallback(async (refresh: boolean): Promise<void> => {
    const r = await apiGet<FlowUnitsResponse>(refresh ? `${UNITS_PATH}?refresh=1` : UNITS_PATH);
    setBusy(false);
    if (r.ok) {
      setData(r.data);
      setRound((n) => n + 1);
    } else if (r.error instanceof AuthRequiredError) {
      redirectToLogin();
    } else {
      setError(errorText(r.error));
    }
  }, []);

  useEffect(() => {
    const timer = window.setTimeout(() => void load(false), 0);
    return () => { window.clearTimeout(timer); };
  }, [load]);

  if (data === null) {
    return (
      <section>
        <h2 className="w8-h2">ユニットの人</h2>
        {error === '' ? <p>読み込んでいます…</p> : <p role="alert" className="w8-alert w8-alert-red">{error}</p>}
      </section>
    );
  }
  return (
    <UnitsView
      key={round}
      data={data}
      busy={busy}
      message={message}
      error={error}
      onRefresh={() => {
        setBusy(true);
        setMessage('');
        setError('');
        void load(true);
      }}
      onSave={(changes) => {
        setBusy(true);
        setMessage('');
        setError('');
        const body: FlowUnitsSave = { version: data.version, changes };
        void apiPut<FlowUnitsResponse>(UNITS_PATH, body).then((r) => {
          setBusy(false);
          if (r.ok) {
            setData(r.data);
            setRound((n) => n + 1);
            setMessage(`${String(changes.length)} 人分を保存しました。`);
            return;
          }
          setError(errorText(r.error));
          // ほかの保存が先に入ったとき: 最新の一覧にして、理由は残す
          if (r.error instanceof ApiHttpError && r.error.status === 409) void load(false);
        });
      }}
    />
  );
}

function FixtureUnits() {
  const [message, setMessage] = useState('');
  return (
    <UnitsView
      data={UNITS_FIXTURE}
      busy={false}
      message={message}
      error=""
      onSave={() => { setMessage('架空の見本なので、保存はしません。'); }}
    />
  );
}

export function FlowUnitsPanel() {
  return new URLSearchParams(window.location.search).get('mode') === 'fixture' ? <FixtureUnits /> : <LiveUnits />;
}
