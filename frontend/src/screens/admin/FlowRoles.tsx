// /app/admin?view=flow-roles: 担当の対応表の候補を確かめる画面 (仕様の 3-2)。オーナーと管理者だけ。
// 候補は GET /api/flow/roles/candidates、決定は POST /api/flow/roles/decide。&mode=fixture で架空のデータ。
// 候補は候補のまま出す。管理者が「確かめた」を押した行だけが、確かめた対応 (roles) に入る。
import { useCallback, useEffect, useRef, useState } from 'react';
import { ApiHttpError, AuthRequiredError, apiGet, apiPost, type ApiError } from '../../api/client';
import type { CandidateRow } from '../../generated/CandidateRow';
import type { FlowRoleDecisionRequest } from '../../generated/FlowRoleDecisionRequest';
import type { FlowRolesResponse } from '../../generated/FlowRolesResponse';
import { redirectToLogin } from '../../shell/navigation';

const CANDIDATES_PATH = '/api/flow/roles/candidates';
const DECIDE_PATH = '/api/flow/roles/decide';
/** 候補を作っている間、取り直す間隔 */
const POLL_MS = 5_000;

/** 確からしさは文字と印で出す (色だけに頼らない) */
function confidenceText(c: CandidateRow['confidence']): string {
  if (c === 'high') return '高 ◎';
  if (c === 'mid') return '中 ○';
  return '低 △';
}

function isFixture(): boolean {
  return typeof window !== 'undefined' && new URLSearchParams(window.location.search).get('mode') === 'fixture';
}

function rowKey(r: CandidateRow): string {
  return `${r.role}\u0000${r.unit}\u0000${r.email}`;
}

/** ユニットごとに 1 人の役割。確かめるにはユニットの名前が要る */
const UNIT_LEAD = 'ユニット長';
/** 何人でも選べる役割（応募の一次対応。D245） */
const FIRST_CONTACT = '一次対応の担当';
/** 配る前のリストを持つ人（D287）。何人でも選べる。数え方の印だけで、やることは出さない */
const HOLDER = '預かり役';
const MANY = [FIRST_CONTACT, HOLDER];

function needsUnit(role: string, unit: string): boolean {
  return role === UNIT_LEAD && unit.trim() === '';
}

function errorCode(e: ApiError): string {
  const code = e instanceof ApiHttpError ? (e.body as { error?: unknown } | undefined)?.error : '';
  return typeof code === 'string' ? code : '';
}

function errorText(e: ApiError, saving: boolean): { title: string; detail: string } {
  if (e instanceof ApiHttpError) {
    const body = e.body as { message?: unknown } | undefined;
    const message = typeof body?.message === 'string' ? body.message : '';
    if (e.status === 403) {
      return {
        title: 'オーナーと管理者だけ',
        detail: message !== '' ? message : 'この画面は、オーナーと管理者だけが見られます。',
      };
    }
    if (message !== '') return { title: saving ? '保存できませんでした' : '読み込めませんでした', detail: message };
  }
  return saving
    ? { title: '保存できたか確かめられません', detail: '画面を開き直して、確かめた対応を見てください。' }
    : { title: 'サーバ応答を取得できませんでした', detail: e.message };
}

function localTime(iso: string): string {
  return iso === '' ? '-' : iso.replace('T', ' ').slice(0, 16);
}

/** 押した操作ごとの、保存できたときの文 */
const SAVED: Record<string, string> = {
  confirm: '保存しました。確かめた対応に入り、割り当てに使われます。',
  unconfirm: '確かめを外しました。この人は割り当てに使われません。',
  dismiss: '候補から外しました。確かめた対応は変わっていません。',
  restore: '候補に戻しました。確かめるまで割り当てには使われません。',
};

/** 預かり役は割り当てに使わないので、文を分ける。件数に効くのは次の周回から */
const SAVED_HOLDER: Record<string, string> = {
  ...SAVED,
  confirm: '保存しました。預かり役に入りました。件数は次の読み直し（15 分ほど）から変わります。',
  unconfirm: '預かり役から外しました。件数は次の読み直し（15 分ほど）から変わります。',
};

/** 架空の見本 (画面を偽のデータで確かめるため。保存はしない) */
export const FIXTURE: FlowRolesResponse = {
  as_of: '2026-12-30T09:00:00+09:00',
  source: 'live',
  computing: false,
  stale: false,
  read: {
    owners: 12,
    archived_owners: 2,
    deals: 340,
    history_deals: 340,
    changes: 96,
    truncated_deals: false,
    truncated_history: false,
  },
  rows: [
    {
      role: '事業部長',
      unit: 'BPO・FS',
      unit_note: '',
      function: '',
      email: 'leader@example.com',
      name: '架空 一郎',
      teams: ['BPO_リクロジ', '新規営業'],
      confidence: 'mid',
      evidence: [
        {
          source: 'owner_history',
          count: 12,
          window_days: 90,
          text: '直近 90 日に、ほかの人の取引 12 件の担当をまとめて付け替えた（1 回・担当の変更履歴から）',
        },
        { source: 'teams', count: 2, window_days: 0, text: 'HubSpot のチーム「BPO_リクロジ・新規営業」' },
      ],
      evidence_text:
        '直近 90 日に、ほかの人の取引 12 件の担当をまとめて付け替えた（1 回・担当の変更履歴から）／HubSpot のチーム「BPO_リクロジ・新規営業」',
      also_roles: ['SV'],
      confirmable: true,
      confirmed_state: 'none',
      changed: false,
      change_note: '',
      dismissed: false,
      load_note: '',
    },
    {
      role: 'SV',
      unit: 'BPO',
      unit_note: '',
      function: 'CS',
      email: 'leader@example.com',
      name: '架空 一郎',
      teams: ['BPO_リクロジ'],
      confidence: 'mid',
      evidence: [
        {
          source: 'owner_history',
          count: 12,
          window_days: 90,
          text: '直近 90 日に、ほかの人の取引 12 件の担当をまとめて付け替えた（1 回・担当の変更履歴から）',
        },
        { source: 'deals', count: 4, window_days: 90, text: '直近 90 日に更新された納品管理の取引で、コンサル担当（consultant）になっているもの 4 件' },
      ],
      evidence_text:
        '直近 90 日に、ほかの人の取引 12 件の担当をまとめて付け替えた（1 回・担当の変更履歴から）／直近 90 日に更新された納品管理の取引で、コンサル担当（consultant）になっているもの 4 件',
      also_roles: ['事業部長'],
      confirmable: true,
      confirmed_state: 'none',
      changed: true,
      change_note: '前回からユニット・担当の種類・確からしさのどれかが変わりました',
      dismissed: false,
      load_note: '',
    },
    {
      role: 'ユニット長',
      unit: '第1ユニット',
      unit_note: 'HubSpot のチームに入っていません',
      function: 'FS',
      email: 'unit@example.com',
      name: '架空 二郎',
      teams: [],
      confidence: 'mid',
      evidence: [
        { source: 'org_records', count: 1, window_days: 0, text: '毎朝の記録の units・members で「第1ユニット」の「ユニット長」' },
      ],
      evidence_text: '毎朝の記録の units・members で「第1ユニット」の「ユニット長」',
      also_roles: [],
      confirmable: true,
      confirmed_state: 'none',
      changed: false,
      change_note: '',
      dismissed: false,
      load_note: '',
    },
  ],
  assignments: [
    {
      email: 'leader@example.com',
      name: '架空 一郎',
      function: 'CS',
      count: 4,
      text: '直近 90 日に更新された取引で CS のもの 4 件',
    },
    {
      email: 'unit@example.com',
      name: '架空 二郎',
      function: 'FS',
      count: 21,
      text: '直近 90 日に更新された取引で FS のもの 21 件',
    },
  ],
  unfilled_roles: [
    {
      role: '業務管理部',
      reason: 'HubSpot の担当・チーム・履歴からは出ません。人を入れてください',
      confirmable: true,
    },
    { role: '経理', reason: 'HubSpot の担当・チーム・履歴からは出ません。人を入れてください', confirmable: true },
    { role: '管理', reason: 'HubSpot の担当・チーム・履歴からは出ません。人を入れてください', confirmable: true },
  ],
  excluded: [
    {
      email: 'retired@example.com',
      name: '架空 三郎',
      reason: 'アーカイブ済み（退職など）のため、割り当てに使えません',
    },
  ],
  confirmed: [],
  confirmed_issues: [],
  config_roles: [],
  removed: [],
  notes: ['架空の見本です（保存はしません）'],
  problems: [],
  config: {
    lookback_days: 90,
    bulk_min_deals: 5,
    mid_deals: 10,
    high_deals: 30,
    assign_min_deals: 3,
    bpo_teams: ['BPO_リクロジ'],
    fs_teams: ['新規営業'],
    fs_apo_stage: { pipeline: '21724969', stage: '', stage_id: '52035886' },
    bpo_apo_stage: { pipeline: '753186575', stage: 'アポ日確定', stage_id: '' },
    bulk_owner_roles: ['事業部長', 'SV'],
    bulk_consultant_roles: ['マネージャー'],
    unit_leader_role: 'ユニット長',
    unit_leader_keywords: ['ユニット長'],
    dept_role_hints: {},
  },
  known_roles: ['事業部長', 'マネージャー', 'SV', '業務管理部', '経理', '管理', 'ユニット長', '一次対応の担当', '預かり役'],
};

interface ViewProps {
  data: FlowRolesResponse;
  busy: boolean;
  message: string;
  error: { title: string; detail: string } | null;
  /** 「直す」を開いている行 (保存できたとき・読み直したときに閉じる) */
  editing: Editing | null;
  onEdit: (e: Editing | null) => void;
  onDecide: (req: FlowRoleDecisionRequest) => void;
  onRefresh?: () => void;
  /** HubSpot の担当者に見つからない人。もう一度確かめてから保存する */
  ack: { req: FlowRoleDecisionRequest; reason: string } | null;
  onAckCancel: () => void;
}

interface Editing {
  key: string;
  role: string;
  email: string;
  unit: string;
}

/** 候補の無い役割に人を入れるときの、入力欄の鍵の頭 */
const ADD = 'add\u0000';

/** 「直す」「人を入れる」の入力欄。行が変わったら作り直す (`key`) */
function EditForm({
  initial,
  knownRoles,
  busy,
  onSubmit,
  onCancel,
}: {
  initial: Editing;
  knownRoles: string[];
  busy: boolean;
  onSubmit: (e: Editing) => void;
  onCancel: () => void;
}) {
  const [form, setForm] = useState<Editing>(initial);
  return (
    <div className="w8-form" data-testid="flow-roles-edit">
      <label>
        <span>役割</span>
        <select value={form.role} onChange={(e) => { setForm({ ...form, role: e.target.value }); }}>
          <option value="">選んでください</option>
          {knownRoles.map((r) => (
            <option key={r} value={r}>
              {r}
            </option>
          ))}
        </select>
      </label>
      <label>
        <span>人（メール）</span>
        <input
          type="email"
          value={form.email}
          onChange={(e) => { setForm({ ...form, email: e.target.value }); }}
        />
      </label>
      {MANY.includes(form.role) ? null : (
        <label>
          <span>ユニット</span>
          <input type="text" value={form.unit} onChange={(e) => { setForm({ ...form, unit: e.target.value }); }} />
        </label>
      )}
      <button
        type="button"
        className="w8-button"
        disabled={busy || form.role === '' || form.email.trim() === '' || needsUnit(form.role, form.unit)}
        onClick={() => { onSubmit({ ...form, email: form.email.trim(), unit: form.unit.trim() }); }}
      >
        {initial.key.startsWith(ADD) ? '入れて確かめる' : '直して確かめる'}
      </button>{' '}
      <button type="button" className="w8-button" onClick={onCancel}>
        やめる
      </button>
      {needsUnit(form.role, form.unit) ? (
        <p className="w8-xs">ユニット長はユニットごとに 1 人です。ユニットの名前を入れてください。</p>
      ) : null}
    </div>
  );
}

function decision(
  row: CandidateRow,
  action: FlowRoleDecisionRequest['action'],
): FlowRoleDecisionRequest {
  return {
    role: row.role,
    email: row.email,
    action,
    unit: row.unit,
    from_role: '',
    from_email: '',
    from_unit: '',
    evidence_text: row.evidence_text,
    accept_unlisted: false,
  };
}

/** 行ごとの操作。確かめた人・確かめられない役割・確かめた人と違う候補では、押せるものが変わる */
function RowActions({
  row,
  busy,
  onDecide,
  onEdit,
}: {
  row: CandidateRow;
  busy: boolean;
  onDecide: (req: FlowRoleDecisionRequest) => void;
  onEdit: () => void;
}) {
  const dismiss = (
    <button type="button" className="w8-button" disabled={busy} onClick={() => { onDecide(decision(row, 'dismiss')); }}>
      外す
    </button>
  );
  const edit = (
    <button type="button" className="w8-button" disabled={busy} onClick={onEdit}>
      直す
    </button>
  );
  if (row.confirmed_state === 'same') {
    return (
      <>
        <span className="w8-badge w8-badge-admin">確かめた人</span>{' '}
        <button type="button" className="w8-button" disabled={busy} onClick={() => { onDecide(decision(row, 'unconfirm')); }}>
          確かめを外す
        </button>{' '}
        {edit}
      </>
    );
  }
  if (!row.confirmable) {
    return (
      <>
        <span className="w8-xs w8-muted">流れの見張り役の表にまだ無い役割なので、確かめられません（直すで役割を変えられます）</span>{' '}
        {edit} {dismiss}
      </>
    );
  }
  if (row.confirmed_state === 'different') {
    return (
      <>
        <span className="w8-xs">確かめた人と違う候補です。置き換えるには、先に確かめた人を外してください</span> {edit} {dismiss}
      </>
    );
  }
  if (needsUnit(row.role, row.unit)) {
    return (
      <>
        <span className="w8-xs">ユニットが分かりません。「直す」でユニットの名前を入れると確かめられます</span> {edit} {dismiss}
      </>
    );
  }
  return (
    <>
      <button type="button" className="w8-button" disabled={busy} onClick={() => { onDecide(decision(row, 'confirm')); }}>
        このまま確かめる
      </button>{' '}
      {edit} {dismiss}
    </>
  );
}

export function RolesView({
  data,
  busy,
  message,
  error,
  editing,
  onEdit,
  onDecide,
  onRefresh,
  ack,
  onAckCancel,
}: ViewProps) {
  const active = data.rows.filter((r) => !r.dismissed);
  const dismissed = data.rows.filter((r) => r.dismissed);
  const holderChosen = data.confirmed.some((c) => c.role === HOLDER);
  // ユニット長はユニットごと、一次対応の担当・預かり役は何人でも選べるので、1 人確かめた後も入れられるようにする
  const unfilled = [
    ...data.unfilled_roles.filter((u) => !MANY.includes(u.role)),
    ...[
      { role: UNIT_LEAD, reason: 'ユニットごとに 1 人です。候補に無いユニットの人は、ここから入れられます', confirmable: true },
      { role: FIRST_CONTACT, reason: '何人でも選べます。選んだ人に、応募の一次対応を同じ数ずつ分けて出します。1 人ずつ入れてください', confirmable: true },
      {
        role: HOLDER,
        reason: `配る前のリストを持つ人です。何人でも選べます。選んだ人の取引は「架電していない件数」に入れず、「取り込んだリストを配る」に出します（この役の分のやることは出ません）。1 人ずつ入れてください${holderChosen ? '' : '。まだ選ばれていないので、架電していない取引を多く持つ人を仮に預かりと見ています'}`,
        confirmable: true,
      },
    ].filter((u) => MANY.includes(u.role) || !data.unfilled_roles.some((x) => x.role === u.role)),
  ];
  return (
    <>
      <h1 className="w8-h1">担当の対応表の候補</h1>
      <p className="w8-subtle">
        候補は候補のままです。割り当てや知らせに使うのは、「確かめる」を押した人だけです。
      </p>
      <p className="w8-xs w8-muted">
        候補を作った時刻: {localTime(data.as_of)}
        {data.source === 'stored' ? '（前に保存した候補です。古い可能性があります）' : ''}
        {' ・ '}担当者 {data.read.owners} 人（アーカイブ済み {data.read.archived_owners} 人）・取引 {data.read.deals} 件・
        担当の変更 {data.read.changes} 件
        {data.read.truncated_deals ? ' ・ 取引は上限で途中まで' : ''}
        {data.read.truncated_history ? ' ・ 変更履歴は一部の取引だけ' : ''}
      </p>
      {onRefresh ? (
        <p>
          <button type="button" className="w8-button" disabled={busy || data.computing} onClick={onRefresh}>
            HubSpot を読み直す
          </button>
        </p>
      ) : null}
      {data.computing ? (
        <p role="status" className="w8-flash" data-testid="flow-roles-computing">
          HubSpot を読んで候補を作っています（数分かかることがあります）。できたら自動で入れ替わります。
        </p>
      ) : null}
      {ack !== null ? (
        <div role="alert" className="w8-alert" data-testid="flow-roles-ack">
          <h1>もう一度確かめてください</h1>
          <p>
            {ack.req.role}: {ack.req.email}
          </p>
          <p>{ack.reason}。メールに間違いが無ければ、このまま確かめられます。</p>
          <button
            type="button"
            className="w8-button"
            disabled={busy}
            onClick={() => { onDecide({ ...ack.req, accept_unlisted: true }); }}
          >
            この人で確かめる
          </button>{' '}
          <button type="button" className="w8-button" disabled={busy} onClick={onAckCancel}>
            やめる
          </button>
        </div>
      ) : null}
      {error ? (
        <div role="alert" className="w8-alert w8-alert-red" data-testid="flow-roles-error">
          <h1>{error.title}</h1>
          <p>{error.detail}</p>
        </div>
      ) : null}
      {message !== '' ? (
        <p role="status" className="w8-flash" data-testid="flow-roles-message">
          {message}
        </p>
      ) : null}
      {data.problems.length > 0 ? (
        <div className="w8-alert" data-testid="flow-roles-problems">
          <h1>読めなかった所があります</h1>
          {data.problems.map((p) => (
            <p key={p}>{p}</p>
          ))}
        </div>
      ) : null}

      <h2 className="w8-h2">候補の表（{active.length} 行）</h2>
      {active.length === 0 ? (
        <p className="w8-empty">候補は出ていません。</p>
      ) : (
        <div className="w8-table-wrap">
          <table className="w8-table" data-testid="flow-roles-table">
            <thead>
              <tr>
                <th>役割</th>
                <th>ユニット</th>
                <th>担当の種類</th>
                <th>人</th>
                <th>根拠</th>
                <th>確からしさ</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              {active.map((row) => (
                <tr key={rowKey(row)} data-testid={`flow-role-${row.role}-${row.email}`}>
                  <td>
                    {row.role}
                    {row.changed ? (
                      <div className="w8-xs">
                        <span className="w8-badge">変わった</span> {row.change_note}
                      </div>
                    ) : null}
                    {row.also_roles.length > 0 ? (
                      <div className="w8-xs w8-muted">同じ人が次の役割の候補でもあります: {row.also_roles.join('・')}</div>
                    ) : null}
                  </td>
                  <td>
                    {row.unit === '' ? '-' : row.unit}
                    {row.unit_note !== '' ? <div className="w8-xs w8-muted">{row.unit_note}</div> : null}
                  </td>
                  <td>{row.function === '' ? '-' : row.function}</td>
                  <td>
                    {row.name}
                    <div className="w8-xs w8-muted">{row.email}</div>
                    {row.load_note !== '' ? <div className="w8-xs">{row.load_note}</div> : null}
                  </td>
                  <td className="w8-xs">
                    {row.evidence.map((e) => (
                      <div key={`${e.source}-${e.text}`}>
                        {e.text}（{e.count} 件{e.window_days > 0 ? <>・{e.window_days} 日分</> : ''}）
                      </div>
                    ))}
                  </td>
                  <td>{confidenceText(row.confidence)}</td>
                  <td>
                    <RowActions
                      row={row}
                      busy={busy}
                      onDecide={onDecide}
                      onEdit={() => {
                        onEdit({
                          key: rowKey(row),
                          role: data.known_roles.includes(row.role) ? row.role : '',
                          email: row.email,
                          unit: row.unit,
                        });
                      }}
                    />
                    {editing !== null && editing.key === rowKey(row) ? (
                      <EditForm
                        key={editing.key}
                        initial={editing}
                        knownRoles={data.known_roles}
                        busy={busy}
                        onSubmit={(form) => {
                          onDecide({
                            role: form.role,
                            email: form.email,
                            action: 'confirm',
                            unit: form.unit,
                            from_role: row.role,
                            from_email: row.email,
                            from_unit: row.unit,
                            evidence_text: row.evidence_text,
                            accept_unlisted: false,
                          });
                        }}
                        onCancel={() => { onEdit(null); }}
                      />
                    ) : null}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {dismissed.length > 0 ? (
        <>
          <h2 className="w8-h2">外した行（{dismissed.length} 行）</h2>
          <div className="w8-table-wrap">
            <table className="w8-table w8-table-dense" data-testid="flow-roles-dismissed">
              <thead>
                <tr>
                  <th>役割</th>
                  <th>人</th>
                  <th>操作</th>
                </tr>
              </thead>
              <tbody>
                {dismissed.map((row) => (
                  <tr key={rowKey(row)}>
                    <td>{row.role}</td>
                    <td>
                      {row.name}
                      <div className="w8-xs w8-muted">{row.email}</div>
                    </td>
                    <td>
                      <button
                        type="button"
                        className="w8-button"
                        disabled={busy}
                        onClick={() => { onDecide(decision(row, 'restore')); }}
                      >
                        候補に戻す
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      ) : null}

      <h2 className="w8-h2">確かめた対応（{data.confirmed.length} 件）</h2>
      {data.confirmed.length === 0 ? (
        <p className="w8-empty">まだ確かめた対応はありません。</p>
      ) : (
        <div className="w8-table-wrap">
          <table className="w8-table" data-testid="flow-roles-confirmed">
            <thead>
              <tr>
                <th>役割</th>
                <th>人</th>
                <th>ユニット</th>
                <th>確かめた人</th>
                <th>時刻</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              {data.confirmed.map((c) => (
                <tr key={`${c.role}-${c.unit}-${c.email}`}>
                  <td>{c.role}</td>
                  <td>
                    {c.name === '' ? '-' : c.name}
                    <div className="w8-xs w8-muted">{c.email}</div>
                  </td>
                  <td>{c.unit === '' ? '-' : c.unit}</td>
                  <td className="w8-xs">{c.decided_by === '' ? '-' : c.decided_by}</td>
                  <td className="w8-xs">{localTime(c.decided_at)}</td>
                  <td>
                    <button
                      type="button"
                      className="w8-button"
                      disabled={busy}
                      onClick={() => {
                        onDecide({
                          role: c.role,
                          email: c.email,
                          action: 'unconfirm',
                          unit: c.unit,
                          from_role: '',
                          from_email: '',
                          from_unit: '',
                          evidence_text: '',
                          accept_unlisted: false,
                        });
                      }}
                    >
                      確かめを外す
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {data.config_roles.length > 0 ? (
        <p className="w8-alert" data-testid="flow-roles-config">
          確かめていない次の役割には、決まりの表の設定の値が使われます: {data.config_roles.join('・')}
        </p>
      ) : null}

      {data.confirmed_issues.length > 0 ? (
        <>
          <h2 className="w8-h2">確かめた対応と食い違う所</h2>
          <ul data-testid="flow-roles-issues">
            {data.confirmed_issues.map((i) => (
              <li key={`${i.role}-${i.email}-${i.kind}`}>
                {i.role}（{i.email}）: {i.text}
              </li>
            ))}
          </ul>
          <p className="w8-xs w8-muted">確かめた対応は自動で書き換えません。直すときは「確かめを外す」か「直す」を押してください。</p>
        </>
      ) : null}

      <h2 className="w8-h2">人が決まっていない役割</h2>
      {data.unfilled_roles.length === 0 ? (
        <p className="w8-empty">すべての役割に候補か確かめた対応があります。</p>
      ) : null}
      <ul data-testid="flow-roles-unfilled">
        {unfilled.map((u) => (
          <li key={u.role}>
            {u.role}: {u.reason}{' '}
            {u.confirmable ? (
              <button
                type="button"
                className="w8-button"
                disabled={busy}
                onClick={() => { onEdit({ key: ADD + u.role, role: u.role, email: '', unit: '' }); }}
              >
                人を入れる
              </button>
            ) : null}
            {editing !== null && editing.key === ADD + u.role ? (
              <EditForm
                key={editing.key}
                initial={editing}
                knownRoles={[u.role]}
                busy={busy}
                onSubmit={(form) => {
                  onDecide({
                    role: u.role,
                    email: form.email,
                    action: 'confirm',
                    unit: form.unit,
                    from_role: '',
                    from_email: '',
                    from_unit: '',
                    evidence_text: '',
                    accept_unlisted: false,
                  });
                }}
                onCancel={() => { onEdit(null); }}
              />
            ) : null}
          </li>
        ))}
      </ul>

      {data.removed.length > 0 ? (
        <>
          <h2 className="w8-h2">前回の候補から外れた行</h2>
          <ul>
            {data.removed.map((r) => (
              <li key={`${r.role}-${r.email}`}>
                {r.role}（{r.email}）
              </li>
            ))}
          </ul>
        </>
      ) : null}

      <h2 className="w8-h2">所属の表（役割の候補ではありません）</h2>
      {data.assignments.length === 0 ? (
        <p className="w8-empty">所属の記録はありません。</p>
      ) : (
        <div className="w8-table-wrap">
          <table className="w8-table w8-table-dense" data-testid="flow-roles-assignments">
            <thead>
              <tr>
                <th>担当の種類</th>
                <th>人</th>
                <th className="w8-right">件数</th>
              </tr>
            </thead>
            <tbody>
              {data.assignments.map((a) => (
                <tr key={`${a.function}-${a.email}`}>
                  <td>{a.function}</td>
                  <td>
                    {a.name}
                    <div className="w8-xs w8-muted">{a.email}</div>
                  </td>
                  <td className="w8-right">{a.count}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {data.excluded.length > 0 ? (
        <>
          <h2 className="w8-h2">候補にできなかった人</h2>
          <ul data-testid="flow-roles-excluded">
            {data.excluded.map((p) => (
              <li key={`${p.email}-${p.name}`}>
                {p.name}（{p.email === '' ? 'メールなし' : p.email}）: {p.reason}
              </li>
            ))}
          </ul>
        </>
      ) : null}

      {data.notes.length > 0 ? (
        <>
          <h2 className="w8-h2">注意</h2>
          <ul data-testid="flow-roles-notes">
            {data.notes.map((n) => (
              <li key={n}>{n}</li>
            ))}
          </ul>
        </>
      ) : null}

      <h2 className="w8-h2">候補の決まり（仮。設定で変えられます）</h2>
      <p className="w8-xs w8-muted">
        直近 {data.config.lookback_days} 日・まとめて付け替えたと数える最小 {data.config.bulk_min_deals} 件・確からしさ 中{' '}
        {data.config.mid_deals} 件 / 高 {data.config.high_deals} 件・担当をまとめて付け替えた人に出す役割{' '}
        {data.config.bulk_owner_roles.join('・')}・consultant をまとめて付け替えた人に出す役割{' '}
        {data.config.bulk_consultant_roles.join('・')}
      </p>
    </>
  );
}

function FixturePanel() {
  const [message, setMessage] = useState('');
  const [editing, setEditing] = useState<Editing | null>(null);
  return (
    <RolesView
      data={FIXTURE}
      busy={false}
      message={message}
      error={null}
      editing={editing}
      onEdit={setEditing}
      ack={null}
      onAckCancel={() => undefined}
      onDecide={() => {
        setEditing(null);
        setMessage('架空の見本なので、保存はしません。');
      }}
    />
  );
}

function LivePanel() {
  const [data, setData] = useState<FlowRolesResponse | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const [error, setError] = useState<{ title: string; detail: string } | null>(null);
  const [editing, setEditing] = useState<Editing | null>(null);
  const [ack, setAck] = useState<ViewProps['ack']>(null);
  // 後から始めた読み込み・保存があれば、前の読み込みの結果で画面を戻さない
  const turn = useRef(0);

  const load = useCallback(async (refresh: boolean): Promise<void> => {
    const mine = ++turn.current;
    const r = await apiGet<FlowRolesResponse>(refresh ? `${CANDIDATES_PATH}?refresh=1` : CANDIDATES_PATH);
    if (mine !== turn.current) return;
    if (r.ok) {
      setData(r.data);
      setError(null);
    } else if (r.error instanceof AuthRequiredError) {
      redirectToLogin();
    } else {
      setError(errorText(r.error, false));
      // 作っている途中なら、次の取り直しを続ける
      setData((d) => (d === null ? null : { ...d }));
    }
  }, []);

  // 最初の読み込みと、候補を作っている間の取り直し
  useEffect(() => {
    const first = data === null && error === null;
    if (busy || (!first && data?.computing !== true)) return undefined;
    const timer = window.setTimeout(() => void load(false), first ? 0 : POLL_MS);
    return () => {
      window.clearTimeout(timer);
    };
  }, [busy, data, error, load]);

  const decide = (req: FlowRoleDecisionRequest): void => {
    turn.current += 1;
    setBusy(true);
    setMessage('');
    setError(null);
    setAck(null);
    void apiPost<FlowRolesResponse>(DECIDE_PATH, req).then((r) => {
      setBusy(false);
      if (r.ok) {
        setData(r.data);
        setEditing(null);
        setMessage((req.role === HOLDER ? SAVED_HOLDER : SAVED)[req.action] ?? '保存しました。');
        return;
      }
      const text = errorText(r.error, true);
      if (errorCode(r.error) === 'needs_ack') {
        setAck({ req, reason: text.detail });
        return;
      }
      if (errorCode(r.error) === 'changed') {
        // ほかの保存が先に入った: 最新の状態を出してから、理由を出す
        void load(false).then(() => {
          setError(text);
        });
        return;
      }
      setError(text);
    });
  };

  if (data === null) {
    if (error === null) return <p data-testid="flow-roles-loading">読み込んでいます…</p>;
    return (
      <div role="alert" className="w8-alert w8-alert-red" data-testid="flow-roles-error">
        <h1>{error.title}</h1>
        <p>{error.detail}</p>
      </div>
    );
  }
  return (
    <RolesView
      data={data}
      busy={busy}
      message={message}
      error={error}
      editing={editing}
      onEdit={setEditing}
      onDecide={decide}
      ack={ack}
      onAckCancel={() => { setAck(null); }}
      onRefresh={() => {
        setEditing(null);
        setMessage('');
        setError(null);
        void load(true);
      }}
    />
  );
}

export function FlowRolesPanel() {
  return isFixture() ? <FixturePanel /> : <LivePanel />;
}
