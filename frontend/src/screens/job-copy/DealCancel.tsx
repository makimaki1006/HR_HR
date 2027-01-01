// 案件の画面の「キャンセルの相談」（D286）。CS が理由・返金・申し出の日・希望を入れると、承認から順に「やること」に出る。
// HR_HR の記録だけで、HubSpot には書かない。開いたときだけ読む。
import { useState } from 'react';
import { apiGet, apiPut, ApiHttpError, type ApiError } from '../../api/client';
import type { FlowDealRecords } from '../../generated/FlowDealRecords';
import { dealRecordsUrl } from '../flow/dealRecordsUrl';
import { REQUEST, RequestForm } from '../flow/drafts/cancelForms';
import '../flow/drafts.css';

function text(error: ApiError, fallback: string): string {
  const body = error instanceof ApiHttpError ? (error.body as { message?: unknown } | null | undefined) : null;
  return typeof body?.message === 'string' ? body.message : fallback;
}

export function DealCancel({ dealId }: { dealId: string }) {
  const [data, setData] = useState<FlowDealRecords | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const base = `/api/flow/records/${encodeURIComponent(dealId)}`;

  async function read() {
    const res = await apiGet<FlowDealRecords>(base);
    setData(res.ok ? res.data : null);
    return res.ok ? '' : text(res.error, '記録を読めませんでした。閉じて開き直してください。');
  }
  async function save(kind: string, value: string): Promise<boolean> {
    setBusy(true);
    const seen = data?.records.find(r => r.kind === kind)?.value ?? '';
    const res = await apiPut<unknown>(`${base}/${kind}`, { value, sub_id: '', base: seen });
    const failed = res.ok ? '' : text(res.error, '記録を残せたか確かめられませんでした。開き直して確かめてください。');
    const unread = await read();
    setError(failed || unread);
    setBusy(false);
    return res.ok;
  }

  const request = data?.records.find(r => r.kind === REQUEST);
  return (
    <details
      className="jc-cancel"
      onToggle={event => {
        if (event.currentTarget.open && data === null) void read().then(setError);
      }}
    >
      <summary>キャンセルの相談</summary>
      {error !== '' && <p role="alert">{error}</p>}
      {data === null && error === '' && <p role="status">記録を読んでいます…</p>}
      {data !== null &&
        (data.kinds.some(k => k.kind === REQUEST) ? (
          <>
            <p>お客様からキャンセルの申し出があったら入れます。CS マネージャー（返金ありは事業部長も）の承認から順に「やること」に出て、初回 MTG・定期 MTG・継続の打診の「やること」は止まります。</p>
            <RequestForm key={request?.at ?? ''} records={data.records} busy={busy} save={save} />
            {request !== undefined && <p><a href={dealRecordsUrl(dealId)} target="_blank" rel="noreferrer">承認・合意書・返金の記録を開く（新しいタブ）</a></p>}
          </>
        ) : (
          <p>キャンセルの相談は、納品管理の案件にだけ入れられます。</p>
        ))}
    </details>
  );
}
