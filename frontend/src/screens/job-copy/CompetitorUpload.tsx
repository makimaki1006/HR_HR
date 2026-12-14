import { useRef, useState } from 'react';
import type { ChangeEvent } from 'react';
import type { CompetitorMonth } from '../../generated/CompetitorMonth';
import { createReport, describeFailure, fetchOptions, newProgressId, saveToListing } from '../competitor/api';
import { DEFAULT_FORM, JOB_NAME_MAX_CHARS, buildFormData, validateFile } from '../competitor/form';
import type { SourceType, WageMode } from '../competitor/form';
import type { JobCopyRecord } from './data';
import { loadVersions } from './listingDetailCache';
import { monthJa } from './competitorHistoryModel';

type Status =
  | { kind: 'idle' }
  | { kind: 'working'; step: string }
  | { kind: 'done'; month: string; replaced: boolean }
  | { kind: 'error'; message: string };

const clip = (value: string | null | undefined, max: number) => Array.from((value ?? '').trim()).slice(0, max).join('');

/** 求人の条件（職種名・都道府県・市区町村）。地域は競合調査の選択肢にあるものだけ使う。 */
async function listingConditions(job: JobCopyRecord) {
  const jobName = clip(job.listingSummary?.occupation ?? job.listingSummary?.job_kind ?? '', JOB_NAME_MAX_CHARS);
  const options = await fetchOptions();
  const prefectures = options.ok ? options.data.prefectures : [];
  const prefecture = job.listingPrefecture && prefectures.includes(job.listingPrefecture) ? job.listingPrefecture : '';
  const cities = options.ok && prefecture ? options.data.municipalities[prefecture] ?? [] : [];
  const municipality = prefecture && job.listingMunicipality && cities.includes(job.listingMunicipality) ? job.listingMunicipality : '';
  return { jobName, prefecture, municipality };
}

/**
 * 求人のページで競合調査の CSV（超調査で取った Indeed の求人一覧）を入れると、
 * レポートを作り、そのままこの求人に今月の記録として保存する（「この求人に記録する」を押す手間をなくす）。
 * 職種名・地域は求人から入れる。Google の検索需要は記録に使わないので取らない。
 */
export function CompetitorUpload({ job, onRecorded }: { job: JobCopyRecord; onRecorded?: ((months: CompetitorMonth[]) => void) | undefined }) {
  const last = job.competitorMonthly?.at(-1);
  const [source, setSource] = useState<SourceType>(last?.conditions.source === 'Indeed PC の一覧CSV' ? 'indeed' : 'indeed_sp');
  const [wage, setWage] = useState<WageMode>(last?.salary.unit === '円/時' ? 'hourly' : 'monthly');
  const [status, setStatus] = useState<Status>({ kind: 'idle' });
  const inputRef = useRef<HTMLInputElement>(null);
  const listingId = job.hubspotId && /^\d+$/.test(job.hubspotId) ? job.hubspotId : null;
  if (!listingId) return null;
  const working = status.kind === 'working';

  const run = async (file: File) => {
    const fileError = validateFile(file);
    if (fileError) { setStatus({ kind: 'error', message: fileError }); return; }
    setStatus({ kind: 'working', step: '求人の条件を確かめています' });
    const conditions = await listingConditions(job);
    setStatus({ kind: 'working', step: 'CSV を集計しています' });
    const report = await createReport(buildFormData({ ...DEFAULT_FORM, ...conditions, includeGoogle: false, sourceType: source, wageMode: wage, file }, newProgressId()));
    if (!report.ok) { setStatus({ kind: 'error', message: describeFailure(report.error, 'report').message }); return; }
    setStatus({ kind: 'working', step: 'この求人に記録しています' });
    const saved = await saveToListing(listingId, report.data.report_id);
    if (!saved.ok) { setStatus({ kind: 'error', message: saved.message }); return; }
    const versions = await loadVersions(listingId, { fresh: true });
    if (versions.ok) onRecorded?.(versions.data.competitor_monthly ?? []);
    setStatus({ kind: 'done', month: saved.saved.month, replaced: saved.saved.replaced });
  };

  const onFile = (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0] ?? null;
    event.target.value = '';
    if (file) void run(file);
  };

  return <div className="lo-competitor-upload jc-no-print" data-testid="competitor-upload">
    <label>CSV の種類<select value={source} disabled={working} onChange={event => { setSource(event.target.value as SourceType); }}><option value="indeed_sp">Indeed（スマホ）</option><option value="indeed">Indeed（PC）</option></select></label>
    <label>給与<select value={wage} disabled={working} onChange={event => { setWage(event.target.value as WageMode); }}><option value="monthly">月給</option><option value="hourly">時給</option></select></label>
    <input ref={inputRef} type="file" accept=".csv,.txt" hidden onChange={onFile} data-testid="competitor-upload-file" />
    <button type="button" className="jc-button" disabled={working} onClick={() => { inputRef.current?.click(); }}>競合の CSV を入れて記録する</button>
    <span role="status" className={status.kind === 'error' ? 'lo-upload-error' : 'lo-upload-status'}>
      {status.kind === 'working' ? `${status.step}…`
        : status.kind === 'done' ? `${monthJa(status.month)}の記録として保存しました${status.replaced ? '（同じ月の記録を置き換えました）' : ''}。`
        : status.kind === 'error' ? status.message
        : '超調査で取った求人一覧の CSV を入れると、この求人の今月の記録になります。'}
    </span>
  </div>;
}
