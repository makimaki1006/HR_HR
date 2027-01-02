import { CrmModeSwitch } from './CrmModeSwitch';
import { FailedWritesBadge } from './FailedWritesBadge';
import { WINBACK_RESULT_NOTE, WINBACK_UNREAD_EMPTY, winbackExcludedNotes, winbackFetch, winbackNote } from './winbackList';
import { RECALL_EMPTY, RECALL_RECENT_DAYS, RECALL_SECTION_LABELS, recallCalledOnly, recallFetch, recallHeadAt, recallNote, recallNotes, recallOld, recallSummaryOf, recallUrl } from './recallList';
import './applicants.css';
import { QueueToolbar } from './QueueToolbar';
import { QueuePipelinePicker } from './QueuePipelinePicker';
import { selectedPipelineIds, withPipelines, withTarget, sortsFor, RANK_SORT } from './queueModel';
import { cameFromFlow } from '../../shared/backToFlow';
import { SavedViews } from './SavedViews';
import { BarMenu } from './BarMenu';
import { queueQuery, selectedViewId, viewSearch } from './savedViewsModel';
import { useDismiss } from './useDismiss';
import { QueueSortDialog } from './QueueSortDialog';
import { StageBreakdownDialog } from './StageBreakdown';
import { QueueGroupEditor, PropertySortPicker } from './QueueConditionGroups';
import { groupsOf, groupPatch } from './queueModel';
import { leavesQueue } from './queueDrop';
import { conditionLabel, parsePropertySort, PROPERTY_SORT_NOTE } from './queuePropertyFilter';
import { EMAIL_SAVED } from './emailApi';
import type { SavedEmailNotice } from './emailApi';
import { Fragment, memo, useCallback, useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState, useSyncExternalStore } from 'react';
import type { CallQueueItem } from '../../generated/CallQueueItem';
import type { CallQueuePartial } from '../../generated/CallQueuePartial';
import type { WorkspaceResponse } from '../../generated/WorkspaceResponse';
import { DatePicker } from '../../components/DatePicker';
import { OwnerFilter } from './OwnerFilter';
import { OwnerChoicesProvider } from './OwnerSelect';
import type { OwnerChoices } from './OwnerSelect';
import { ownerNameMap } from './ownerModel';
import { formatPhoneForDisplay } from './phone';
import {
  DEFAULT_FILTERS, QUEUE_TOTAL_NOTE, QUEUE_TOTAL_NOTE_SHORT, dateValue, filtersKey, parseFilters, parseMode,
  queueCountText, screenSearch, withPipeline,
} from './queueModel';
import type { QueueFilters, QueueMode, QueueSort } from './queueModel';
import { DEFAULT_PIPELINE_ID, findPipeline, pipelineName, pipelinesFor, stageName } from './queuePipelines';
import type { QueuePipelineDef } from './queuePipelines';
import { StageFilter } from './StageFilter';
import { useQueuePipelines } from './useQueuePipelines';
import type { PipelinesFetch } from './useQueuePipelines';
import { useCallQueue } from './useCallQueue';
import { useAutoLoadMore } from './useAutoLoadMore';
import { ActivityLog, DealOverview, rawStopLabel } from './DealDetail';
import { ConflictDialog } from './WriteWidgets';
import { fakeWriteApi } from './fakeWrite';
import { liveWriteApi } from './crmWrite';
import type { WriteApi } from './crmWrite';
import { useCrmWrite } from './useCrmWrite';
import { useWriteBindings } from './writeBindings';
import type { FieldDef, SaveRequest } from './writeModel';
import type { CallBarInfo, StopLabel } from './DealDetail';
import { ZoomPhonePanel } from './ZoomPhonePanel';
import { fixtureDetailFetch, liveDetailFetch, useDealDetail, useDetailPrefetch } from './useDealDetail';
import { dropDealEverywhere } from './detailCache';
import { RowPreview } from './RowPreview';
import { CompanyNoticeDeals, CompanyNoticeText } from './CompanyNotice';
import { useCompanyNotices } from './useCompanyNotices';
import type { NoticesFetch, NoticeState } from './useCompanyNotices';
import type { DetailFetch } from './useDealDetail';
import { useZoomPhone } from './useZoomPhone';
import type { ZoomOptions } from './useZoomPhone';
import type { QueueFetch } from './useCallQueue';
import { TodayMetrics } from './TodayMetrics';
import { fixtureOwnersFetch, liveOwnersFetch, useOwners } from './useOwners';
import type { OwnersFetch } from './useOwners';
import { CallResultForm } from './CallResultForm';
import type { ResultSaved } from './CallResultForm';
import { CenterPanel, CenterTabBar, FixedPanelBody, LinkOpenerContext, LinkView, useCenterTabs, useSearchMode } from './CenterTabs';
import { dealFixedLinks, waitingFixedLinks } from './centerLinks';
import { Dock } from './Dock';
import { clearLegacyLayout, columnOf, dockReducer, loadLayoutWithNotice, localStorageOrNull, saveLayout } from './dockModel';
import type { DockAction, PanelId } from './dockModel';
import { PropertyPanel } from './PropertyPanel';
import { sanitizeSelected } from './propertyModel';
import { useRolePropertyLayout } from './useRolePropertyLayout';
import type { CatalogEntry, CatalogObject, SelectedProps } from './propertyModel';
import { usePropertyCatalog } from './usePropertyCatalog';
import { extraLine, extraParts } from './queueExtra';
import type { CatalogFetch } from './usePropertyCatalog';
import { PARTIAL_LABELS } from './workspaceModel';
import {
  clearDraftEntry, draftKey, emptyResultDraft, emptyStore, loadStore, markRecorded, msUntilNextJstMidnight, nextUnrecorded, optionLabel, putDraft,
  resultTeamOf, saveStore, sessionStorageOrNull, todayJst, withResultProps,
} from './callResultModel';
import type { DraftStore, ResultDraft } from './callResultModel';
import { useResultDefinitions } from './useResultDefinitions';
import type { MetadataFetch } from './useResultDefinitions';
import { useCurrentUser } from './useCurrentUser';
import type { UserFetch } from './useCurrentUser';
import type { DialResult, ZoomPhone } from './useZoomPhone';
import type { EmbedPhase } from './useZoomPhone';
import { toE164Jp } from './smartEmbed';
import type { CallState } from './smartEmbed';
import './crm.css';
import './queue.css';

/** パネルの中で、架電先を選ぶ前・読み込み中・失敗のときに出す一言 (詳しい案内は「案件の概要」に出す) */
export function panelPlaceholder(selected: boolean, phase: 'idle' | 'loading' | 'ready' | 'error' | 'forbidden' | 'waiting'): string {
  if (!selected || phase === 'idle') return '取引一覧から架電先を選ぶと、ここに表示します。';
  if (phase === 'loading' || phase === 'waiting') return '案件の情報を読み込み中…';
  return '案件の情報を表示できません。「案件の概要」の案内を確認してください。';
}

/** 案件の画面から発信した記録。callId は発信の後に最初に始まった (番号の合う) 通話のもの */
export interface DialedFor {
  dealId: string;
  mode: QueueMode;
  /** 発信した番号 (+81…) */
  number: string | null;
  /** 発信した時点で Zoom が持っていた通話 (前の通話の「終了」を新しい案件に付けない) */
  staleCallId: string | null;
  callId: string | null;
}

/** 発信の後に始まった通話を、その発信のものとみなせるか (別の通話・着信・番号違いは紐づけない) */
export function bindsToDial(d: DialedFor, call: CallState): boolean {
  if (d.callId !== null || call.callId === null || call.callId === d.staleCallId || call.phase === 'idle') return false;
  if (call.direction !== null && call.direction !== 'outbound') return false;
  const n = toE164Jp(call.number);
  return d.number === null || n === null || n === d.number;
}

/** 詳細を読み込む前のリンクのタブ (名前だけ。中身は案内) */
const WAITING_NOTE = '案件の詳細を読み込むと表示されます。';

const PHONE_SOURCE_LABELS: Record<string, string> = { deal: '案件', contact: '担当者', mobile: '担当者(携帯)', company: '会社' };

/** 画面の高さがこれ以下 (列が低い) なら、「案件の概要」を 1 行で出す (利用者が切り替えるまで) */
export const COMPACT_OVERVIEW_QUERY = '(max-height: 800px)';

/** メディアクエリに合っているか (matchMedia の無い環境では false) */
export function useMediaQuery(query: string): boolean {
  const subscribe = useCallback((cb: () => void) => {
    if (typeof window.matchMedia !== 'function') return () => undefined;
    const m = window.matchMedia(query);
    m.addEventListener('change', cb);
    return () => { m.removeEventListener('change', cb); };
  }, [query]);
  return useSyncExternalStore(subscribe, () => typeof window.matchMedia === 'function' && window.matchMedia(query).matches, () => false);
}

/** 配置を新しい既定に切り替えたときの 1 回だけの案内 */
export const LAYOUT_UPDATED_NOTE = '画面の配置を更新しました。「求人検索・リンク先」を右の列に移し、検索結果を広く表示します(パネルはタブのドラッグか「⋮」で移せます)。';

/** 矢印キーで行を移ったとき、詳細の取得を待つ時間 (押しっぱなしで HubSpot を連続で呼ばない) */
export const KEY_SELECT_DELAY_MS = 300;
/** 行にポインタ・フォーカスを置いてから、その行の詳細を先読みするまでの時間 (通り過ぎただけでは読まない) */
export const HOVER_PREFETCH_DELAY_MS = 200;

const ymd = (raw: string | null) => dateValue(raw)?.replaceAll('-', '/') ?? null;
/** 一覧の行は幅が狭いので月日だけ (年は title に残す) */
const md = (raw: string | null) => dateValue(raw)?.slice(5).replace('-', '/') ?? null;

export function partialNotes(p: CallQueuePartial | null): string[] {
  if (!p) return [];
  const notes: string[] = [];
  if (p.missing_contacts > 0) notes.push(`担当者情報を取得できなかった行が ${String(p.missing_contacts)} 件あります`);
  if (p.missing_companies > 0) notes.push(`会社情報を取得できなかった行が ${String(p.missing_companies)} 件あります`);
  if (p.failed.length > 0) notes.push(`取得に失敗した部分: ${[...new Set(p.failed.map(f => PARTIAL_LABELS[f] ?? 'その他の情報'))].join('、')}(関連情報を表示できない行があります)`);
  if (p.excluded.no_phone > 0) notes.push(`電話番号がどこにも無いため ${String(p.excluded.no_phone)} 件を除きました`);
  if (p.excluded.stop_reason > 0) notes.push(`架電禁止・ブロック理由があるため ${String(p.excluded.stop_reason)} 件を除きました`);
  if (p.excluded.out_of_scope > 0) notes.push(`対象外(別パイプライン・対象外ステージ・アーカイブ)の ${String(p.excluded.out_of_scope)} 件を除きました`);
  if (p.unknown_stages > 0) notes.push(`架電キューの設定に無いステージが HubSpot に ${String(p.unknown_stages)} 個あり、架電対象外として扱っています(管理者に連絡してください)`);
  return notes;
}

/** Zoom の枠を開いているか (このブラウザに残す。自動で開いたときは残さない) */
export const ZOOM_DRAWER_KEY = 'hrhr.crm.zoomDrawerOpen';
function loadDrawerOpen(): boolean {
  try { return window.localStorage.getItem(ZOOM_DRAWER_KEY) === '1'; } catch { return false; }
}
function saveDrawerOpen(open: boolean) {
  try { window.localStorage.setItem(ZOOM_DRAWER_KEY, open ? '1' : '0'); } catch { /* 残せない環境では毎回閉じた状態から */ }
}

export type ZoomReadiness = 'loading' | 'ready' | 'unavailable' | 'no_response' | 'ringing' | 'connected';
export const ZOOM_READINESS_LABELS: Record<ZoomReadiness, string> = {
  loading: '準備中', ready: '利用可', unavailable: '使えません', no_response: '応答なし', ringing: '呼び出し中', connected: '通話中',
};
/** 上のバーの「Zoom」ボタンに出す状態 */
export function zoomReadiness(embed: EmbedPhase, call: CallState, stalled: boolean): ZoomReadiness {
  if (call.phase === 'ringing') return 'ringing';
  if (call.phase === 'connected') return 'connected';
  if (embed === 'timeout' || embed === 'disabled') return 'unavailable';
  if (embed === 'loading') return 'loading';
  return stalled ? 'no_response' : 'ready';
}

const SCOPE_WORDS: Record<string, string> = { all: '全員', me: '自分', unassigned: '担当者なし' };

/**
 * 応答の scope.owner (all / me / unassigned / owner ID) を、画面の注記に出す名前にする。
 * 名前が分からない所有者 (一覧の読み込み中・失敗) は ID を画面に出さない (ID は ownerScopeTitle の tooltip に出す)
 */
export function ownerScopeLabel(scopeOwner: string, names: ReadonlyMap<string, string>): string {
  return SCOPE_WORDS[scopeOwner] ?? names.get(scopeOwner) ?? '選んだ所有者(名前を取得できません)';
}

/** 名前が分からない所有者のときだけ、tooltip に HubSpot の所有者 ID を出す */
export function ownerScopeTitle(scopeOwner: string, names: ReadonlyMap<string, string>): string | undefined {
  return SCOPE_WORDS[scopeOwner] !== undefined || names.has(scopeOwner) ? undefined : `HubSpot の所有者 ID: ${scopeOwner}`;
}

export interface ConditionChip { key: string; label: string; clear: Partial<QueueFilters>; title?: string | undefined; separator?: boolean }

const range = (from: string, to: string) => `${from ? from.replaceAll('-', '/') : ''}〜${to ? to.replaceAll('-', '/') : ''}`;

/** ステージの絞り込みのチップの文言 (3 つまでは名前、それより多いか名前が分からなければ件数) */
export function stageChipLabel(stages: readonly string[], pipeline: QueuePipelineDef | undefined): string {
  const defs = stages.map(id => pipeline?.stages.find(x => x.id === id));
  if (stages.length > 3 || defs.some(d => !d?.label)) return `ステージ: ${String(stages.length)} 件を選択`;
  return `ステージ: ${defs.map(d => (d ? stageName(d) : '')).join('、')}`;
}

/**
 * 既定と違う絞り込み条件を、外せるチップとして並べる (詳細条件を閉じていても見えるように)。
 * 並び替えとパイプラインは選択欄に出ているので含めない
 */
export function conditionChips(f: QueueFilters, ownerNames: ReadonlyMap<string, string>, pipeline?: QueuePipelineDef): ConditionChip[] {
  const chips: ConditionChip[] = [];
  if (f.q.trim()) chips.push({ key: 'q', label: `キーワード: ${f.q.trim()}`, clear: { q: '' } });
  if (f.owner) chips.push({ key: 'owner', label: `所有者: ${ownerScopeLabel(f.owner, ownerNames)}`, clear: { owner: '' }, title: ownerScopeTitle(f.owner, ownerNames) });
  if (f.due === 'today') chips.push({ key: 'due', label: '次回日が来たものだけ', clear: { due: 'all' } });
  if (f.stages.length > 0) {
    chips.push({ key: 'stages', label: stageChipLabel(f.stages, pipeline ?? findPipeline(f.pipeline)), clear: { stages: [] } });
  }
  if (f.nextFrom || f.nextTo) chips.push({ key: 'next', label: `次回架電日: ${range(f.nextFrom, f.nextTo)}`, clear: { nextFrom: '', nextTo: '' } });
  if (f.lastFrom || f.lastTo) chips.push({ key: 'last', label: `最終架電日: ${range(f.lastFrom, f.lastTo)}`, clear: { lastFrom: '', lastTo: '' } });
  return chips;
}

/** 架電結果の印 (この画面のタブだけに残る) の説明 */
/** 詳細条件のパネルを閉じるクリックに数えない、body 直下などに描く子の画面 */
const DISMISS_IGNORE = '.dp-pop, .sv-backdrop, .cq-sort-dialog, [role="listbox"]';
export const RECORDED_TITLE = 'この画面から架電結果を HubSpot に保存しました(この印はこの画面のタブだけに残ります)';
export const UNSAVED_RECORDED_TITLE = 'HubSpot には保存しました。この印はこの画面に残せないため、閉じたり再読み込みしたりすると消えます';


/** 行は props が同じなら描き直さない (架電結果を 1 文字打つたび・矢印キーで 1 行動くたびに全行を描き直さない) */
/** 点の補足 (title)。何件から出したかと、件数が少ない枠をどの広い枠に寄せたか */
function scoreNote(s: NonNullable<CallQueueItem['contact_score']>): string {
  const cell = `この枠 ${String(s.dials)} 件中、担当者と話せた ${String(s.contacts)} 件`;
  if (s.basis === 'cell') return `${cell}から出した点`;
  const wide = s.prior_basis === 'slot' ? '同じ曜日・時間帯' : s.prior_basis === 'industry' ? '業種全体' : '全体';
  const how = s.basis === 'blend' ? 'の率に寄せた点' : 'の率に置き換えた点';
  return `${cell}。件数が少ないので${wide} (${String(s.prior_dials)} 件中 ${String(s.prior_contacts)} 件) ${how}`;
}

const QueueRow = memo(function QueueRow({ item, ownerName, selected, focusable, recorded, leaving, unsaved, stopLabel, onSelect, onHoverStart, onHoverEnd, catalogIndex, notice = null }: {
  /** 同じ会社の取引の注意 (後から付く)。出さない一覧では null */
  notice?: NoticeState | null;
  /** ポインタ・フォーカスを置いた (先読みの合図) / 離れた */
  onHoverStart?: ((id: string) => void) | undefined; onHoverEnd?: (() => void) | undefined;
  catalogIndex: Record<CatalogObject, Map<string, CatalogEntry>> | null;
  item: CallQueueItem; ownerName?: string | undefined; selected: boolean; focusable: boolean; recorded: boolean; leaving: boolean; unsaved: boolean;
  stopLabel: StopLabel; onSelect: (id: string) => void;
}) {
  const phone = formatPhoneForDisplay(item.phone);
  const next = md(item.next_call_date);
  const last = md(item.last_call_date);
  const dates = [ymd(item.next_call_date) && `次回架電 ${ymd(item.next_call_date) ?? ''}`, ymd(item.last_call_date) && `最終架電 ${ymd(item.last_call_date) ?? ''}`]
    .filter(Boolean).join(' / ');
  const extra = extraParts(item, catalogIndex);
  const flag = item.stop.unreachable_check ? stopLabel('bpo_10', item.stop.unreachable_check) : null;
  const source = item.phone_source ? `${PHONE_SOURCE_LABELS[item.phone_source] ?? item.phone_source}の番号` : undefined;
  return <li className={`cq-row${selected ? ' is-selected' : ''}`}>
    <button type="button" className="cq-row-button" aria-pressed={selected} tabIndex={focusable ? 0 : -1}
      title={item.deal_name ?? undefined} onClick={() => { onSelect(item.deal_id); }}
      onPointerEnter={() => { onHoverStart?.(item.deal_id); }} onPointerLeave={onHoverEnd}
      onFocus={() => { onHoverStart?.(item.deal_id); }} onBlur={onHoverEnd}>
      <span className="cq-row-l1">
        {/* 会社が紐づいていない取引は、真ん中の欄と同じく案件名を出す */}
        <strong className="cq-row-company">{item.company?.name ?? item.deal_name ?? <span className="crm-muted">(名称なし)</span>}</strong>
        {recorded && (unsaved
          ? <span className="cq-recorded is-unsaved" title={UNSAVED_RECORDED_TITLE}><span aria-hidden="true">⚠記録済</span><span className="cq-sr-only">記録済み(HubSpot に保存済み。印は画面を閉じると消えます)</span></span>
          : <span className="cq-recorded" title={RECORDED_TITLE}><span aria-hidden="true">✓記録済</span><span className="cq-sr-only">記録済み(HubSpot に保存済み)</span></span>)}
        {leaving && <span className="cq-leaving" data-testid="queue-row-leaving" title="保存した内容で、いまの条件から外れました。別の行を選ぶと一覧から消えます">条件から外れました</span>}
        {item.stop.prohibited_reason && <span className="cq-stop-badge" title={item.stop.prohibited_reason}>架電禁止</span>}
        {item.stop.block_reason && <span className="cq-stop-badge" title={item.stop.block_reason}>ブロック</span>}
        {flag && <span className="cq-flag" title={`不通時チェック: ${flag}`} aria-label={`不通時チェック: ${flag}`}>不通チェック</span>}
        {item.contact_score && <span className="cq-score" data-testid="queue-row-score" title={scoreNote(item.contact_score)}
          aria-label={`つながりやすさ ${String(Math.round(item.contact_score.rate * 100))}%`}>つながりやすさ {String(Math.round(item.contact_score.rate * 100))}% ({String(item.contact_score.dials)}件)</span>}
        <span className="cq-stage" title={item.stage_label ?? undefined}>{item.stage_label ?? '(ステージ不明)'}</span>
      </span>
      <span className="cq-row-l2">
        {item.contact ? <span className="cq-row-contact">{item.contact.name ?? '(氏名なし)'}
          {item.contact.extra_count > 0 && <small> ほか{item.contact.extra_count}人</small>}</span>
          : <span className="crm-muted">担当者情報を取得できませんでした</span>}
        <span className="cq-sep" aria-hidden="true">·</span>
        {phone ? <span className="cq-phone" title={item.phone ?? undefined} data-source={source}>{phone}</span>
          : <span className="crm-muted">番号を確認できません</span>}
      </span>
      <span className="cq-row-l3" title={dates || undefined}>
        <span>次回 {next ? <><span>{next}</span>{item.next_call_time && <> <span>{item.next_call_time}</span></>}</> : 'なし'}</span>
        <span>最終 {last ? <span>{last}</span> : '未架電'}</span>
        <span>担当 {item.owner_id ? <span title={ownerName ? undefined : `HubSpot の所有者 ID: ${item.owner_id}`}>{ownerName ?? '担当あり'}</span> : 'なし'}</span>
      </span>
      {item.winback && <span className="cq-row-extra" data-testid="queue-row-winback">
        解約 <span className="cq-row-extra-v">{ymd(item.winback.churned_on) ?? '日付なし'}</span>
        {item.winback.called_on && <> <span className="cq-sep" aria-hidden="true">·</span> 解約後の電話 <span className="cq-row-extra-v">{ymd(item.winback.called_on)}</span></>}</span>}
      {item.winback?.notices.map(n => <span key={n} className="cq-row-notice">⚠ {n}</span>)}
      {item.recall && <span className="cq-row-extra" data-testid="queue-row-recall">
        再架電 <span className="cq-row-extra-v">{ymd(item.recall.recall_on) ?? '日付なし'}{item.recall.recall_time && ` ${item.recall.recall_time}時`}</span>
        {item.recall.called_on && <> <span className="cq-sep" aria-hidden="true">·</span> 再架電日以降の連絡 <span className="cq-row-extra-v">{ymd(item.recall.called_on)}</span></>}</span>}
      {item.recall?.notices.map(n => <span key={n} className="cq-row-notice">⚠ {n}</span>)}
      {notice && <CompanyNoticeText state={notice} />}
      {extra.length > 0 && <span className="cq-row-extra" title={extraLine(extra)} data-testid="queue-row-extra">
        {extra.map((x, i) => <span key={x.label}>{i > 0 && <span className="cq-sep" aria-hidden="true"> · </span>}{x.label} <span className="cq-row-extra-v">{x.text}</span></span>)}
      </span>}
    </button>
    {/* リンクはボタンの中に置けないので、行の下に出す */}
    {notice && <CompanyNoticeDeals state={notice} max={2} />}
  </li>;
});

/** 変えたら、同じ会社の注意が変わる項目 (架電禁止理由・ブロック理由・架電禁止先) */
const NOTICE_PROPS: ReadonlySet<string> = new Set(['bpo_3', 'bpo_4', 'forbidden_destination_of_call']);
const EMPTY_IDS: ReadonlySet<string> = new Set();
const REOPEN_PANEL_KEY = 'hrhr.crm.reopenAdvancedPanel';

export function CallQueueScreen({ fetcher, ownersFetcher, detailFetcher, metadataFetcher, userFetcher, pipelinesFetcher, catalogFetcher, writeApi, writePollMs, zoomOptions, initialSearch, now, winback = false, recall = false, noticesFetcher }: {
  /** 同じ会社の取引の注意 (省略すると、実データは /api/crm、架空サンプルは架空の値) */
  noticesFetcher?: NoticesFetch;
  /** 「再契約の先」の一覧 (絞り込みなし。ステージ・担当は変えない) */
  winback?: boolean;
  /** 「再架電日が来た」の並び (担当だけ選べる。架電結果は入れられる) */
  recall?: boolean;
  fetcher?: QueueFetch; ownersFetcher?: OwnersFetch; detailFetcher?: DetailFetch; metadataFetcher?: MetadataFetch; userFetcher?: UserFetch;
  pipelinesFetcher?: PipelinesFetch; catalogFetcher?: CatalogFetch;
  /** 項目の書き換え (省略すると、実データは /api/crm、架空サンプルはメモリの中だけ) */
  writeApi?: WriteApi; writePollMs?: number;
  zoomOptions?: ZoomOptions | undefined; initialSearch?: string; now?: () => number;
}) {
  const search = initialSearch ?? window.location.search;
  const fromFlow = cameFromFlow(search);
  const [mode, setMode] = useState<QueueMode>(() => winback || recall ? 'live' : parseMode(search));
  const [filters, setFilters] = useState<QueueFilters>(() => winback ? DEFAULT_FILTERS : recall ? { ...DEFAULT_FILTERS, owner: parseFilters(search).owner } : parseFilters(search));
  const [recallOlder] = useState(() => recallOld(search));
  const [recallCalled] = useState(() => recallCalledOnly(search));
  const recallFetcher = useMemo(() => recall ? recallFetch(recallOlder, recallCalled) : undefined, [recall, recallOlder, recallCalled]);
  const [breakdownOpen, setBreakdownOpen] = useState(false);
  const [initialQueue] = useState(() => queueQuery(search));
  const [initialQueueKey] = useState(() => filtersKey(filters));
  const [initialMode] = useState(mode);
  const currentQuery = filtersKey(filters) === initialQueueKey && mode === initialMode ? initialQueue : queueQuery(screenSearch(filters, mode));
  const navigateView = useCallback((next: string, opts?: { quiet?: boolean }) => { try { if (opts?.quiet !== true) sessionStorage.setItem(REOPEN_PANEL_KEY, '1'); } catch { /* optional */ } window.location.assign(`${window.location.pathname}${next}`); }, []);
  const [qDraft, setQDraft] = useState(filters.q);
  // ビューを開く・保存すると画面ごと読み込み直すので、詳細条件のパネルは開いたままにする (結果をすぐ見られる)
  const [panelOpen, setPanelOpen] = useState(() => {
    try { return sessionStorage.getItem(REOPEN_PANEL_KEY) === '1'; } catch { return false; }
  });
  useEffect(() => { try { sessionStorage.removeItem(REOPEN_PANEL_KEY); } catch { /* optional */ } }, []);
  const filterBarRef = useRef<HTMLFormElement>(null);
  const [drawerTop, setDrawerTop] = useState(130);
  const [viewName, setViewName] = useState<string | null>(null);
  useLayoutEffect(() => {
    if (!panelOpen || !filterBarRef.current) return;
    const bar = filterBarRef.current;
    const root = bar.parentElement;
    const resize = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    function measure() {
      setDrawerTop(bar.getBoundingClientRect().bottom + 8);
    }
    measure(); resize?.observe(bar);
    const mutation = new MutationObserver(measure);
    if (root) mutation.observe(root, { childList: true });
    window.addEventListener('resize', measure);
    return () => { resize?.disconnect(); mutation.disconnect(); window.removeEventListener('resize', measure); };
  }, [panelOpen]);
  const [sortOpen, setSortOpen] = useState(false);
  // 詳細条件のパネル: 外側のクリックと Esc で閉じる (入力中の内容は条件の変更ごとに URL へ反映済みで、閉じても消えない)。
  // 日付選択・並べ替えの小さな画面・ビューの確認ダイアログは body 直下に描くので、外側に数えない
  const closePanel = useCallback(() => { setPanelOpen(false); }, []);
  // Esc は、フォーカスがパネルの中か、どこにも無い (押したボタンが消えた後など) ときに閉じる。ほかの選択欄の Esc とは重ねない
  const escapePanel = useCallback(() => {
    // パネルの中で開いている選択欄 (ステージ・パイプライン等) があれば、その Esc は選択欄だけを閉じる
    if (document.querySelector('#cq-advanced [aria-expanded="true"]')) return;
    const a = document.activeElement;
    if (a === null || a === document.body || a.closest('#cq-advanced')) setPanelOpen(false);
  }, []);
  useDismiss(filterBarRef, panelOpen, closePanel, escapePanel, DISMISS_IGNORE);
  const [addFocus, setAddFocus] = useState(false);
  const addFocusDone = useCallback(() => { setAddFocus(false); }, []);
  // 日付の検証に使う JST の今日。JST 0 時・画面に戻ったときに取り直す (開いたまま日付をまたいでも昨日を通さない)
  const [nowFn] = useState(() => now ?? Date.now);
  const [today, setToday] = useState(() => todayJst(nowFn()));
  // 「次回日が来たものだけ」は今日で決まるので、日付が変わったら一覧も取り直す
  const { state: rawState, loadMore, reload } = useCallQueue(filters, mode, fetcher ?? (winback ? winbackFetch : recallFetcher), filters.due === 'today' || groupsOf(filters).some(g => g.some(c => ['TODAY', 'BEFORE_TODAY', 'THIS_MONTH', 'LAST_N_DAYS', 'NEXT_N_DAYS'].includes(c.operator))) ? today : '');
  // 「やること」はつながりやすさ順で開く。その順がまだ使えない (点を作っていない・使える人でない) ときは、エラーで止めず今の順で出す
  if (fromFlow && filters.sort === RANK_SORT.value && (rawState.errorKind === 'score_not_ready' || rawState.errorKind === 'score_sort_not_allowed')) setFilters({ ...filters, sort: 'default' });
  // 選んだ案件。モードを切り替えたら選び直す (実データの ID と架空の ID を取り違えない)
  // `?deal=取引ID` (「やること」からの入口) は、一覧に無くてもその取引を開いておく
  const [linked] = useState(() => {
    const id = new URLSearchParams(search).get('deal');
    return !winback && id !== null && /^\d{1,20}$/.test(id) ? { id, mode } : null;
  });
  const [selection, setSelection] = useState<{ id: string; mode: QueueMode } | null>(linked);
  const selectedId = selection !== null && selection.mode === mode ? selection.id : null;
  // 保存して条件から外れた案件。条件・モードを変えたら空に戻す (別の条件では合うかもしれない)。
  // 選んでいる行は、別の行を選ぶまで残す (編集の途中で消えない)。記録して次へは次の行を選ぶので、すぐ消える
  const droppedScope = `${filtersKey(filters)}|${mode}`;
  const [droppedRaw, setDroppedRaw] = useState<{ scope: string; ids: ReadonlySet<string> }>({ scope: '', ids: new Set() });
  const dropped = droppedRaw.scope === droppedScope ? droppedRaw.ids : EMPTY_IDS;
  const state = useMemo(() => (dropped.size === 0 ? rawState : { ...rawState, items: rawState.items.filter(i => !dropped.has(i.deal_id) || i.deal_id === selectedId) }),
    [rawState, dropped, selectedId]);
  const droppedCount = [...dropped].filter(id => id !== selectedId).length;
  const leavingId = selectedId !== null && dropped.has(selectedId) ? selectedId : null;
  // 詳細を読む案件。クリックはすぐ、矢印キーは少し待ってから (selection と違う間は古い詳細を出さない)
  const [detailSel, setDetailSel] = useState<{ id: string; mode: QueueMode } | null>(linked);
  const detailId = detailSel !== null && detailSel.mode === mode ? detailSel.id : null;
  const keyTimer = useRef<number | null>(null);
  // 同じ会社の取引の注意。一覧は待たせず、行が出てから読む。「再契約の先」の行は、印のある会社を外してあるので読まない
  const noticeRows = useMemo(() => winback ? [] : state.items.map(i => i.deal_id), [winback, state.items]);
  const companyNotices = useCompanyNotices(noticeRows, detailId, state.reqId, mode, noticesFetcher);
  const openNotice = detailId === null ? null : companyNotices.of(detailId);
  const retryOpenNotice = companyNotices.retry;
  const retryNotice = useCallback(() => { if (detailId !== null) retryOpenNotice(detailId); }, [detailId, retryOpenNotice]);
  // パネルの配置 (このブラウザに残す。変えても HubSpot は呼ばない)
  // 以前の版の配置だけが残っていたら新しい既定の配置にして、1 回だけ案内を出す (新しい配置を残せたら以前の配置は消す)
  const [initialLayout] = useState(() => loadLayoutWithNotice(localStorageOrNull()));
  const [layout, dispatchLayout] = useReducer(dockReducer, initialLayout.layout);
  useEffect(() => {
    const saved = (event: Event) => {
      if ((event as CustomEvent<SavedEmailNotice>).detail.dealId === selectedId) {
        dispatchLayout({ type: 'activate', panel: 'activity' });
      }
    };
    window.addEventListener(EMAIL_SAVED, saved);
    return () => { window.removeEventListener(EMAIL_SAVED, saved); };
  }, [selectedId]);
  const [layoutNote, setLayoutNote] = useState(initialLayout.migrated);
  useEffect(() => { if (saveLayout(localStorageOrNull(), layout)) clearLegacyLayout(localStorageOrNull()); }, [layout]);
  // 「案件の概要」の 1 行表示: 列が低い (画面の高さが低い) ときは自動で 1 行。利用者が切り替えたらそれに従う
  const shortScreen = useMediaQuery(COMPACT_OVERVIEW_QUERY);
  const [densityPref, setDensityPref] = useState<'auto' | 'full' | 'compact'>('auto');
  const compactOverview = densityPref === 'auto' ? shortScreen : densityPref === 'compact';
  const density = useMemo(() => ({ compact: compactOverview, onToggle: () => { setDensityPref(compactOverview ? 'full' : 'compact'); } }), [compactOverview]);
  // 「プロパティ」パネルで表示する項目 (このブラウザに残す)。項目の一覧に無いもの (HubSpot で消された等) は送らない
  const roleLayout = useRolePropertyLayout(mode, localStorageOrNull(), selection !== null);
  const storedProps = roleLayout.selection;
  // 成績の帯の「⚙ 項目」を開いている (自分の項目の条件に項目の一覧を使う)
  const [metricsSettingsOpen, setMetricsSettingsOpen] = useState(false);
  const catalog = usePropertyCatalog(mode, winback || selection !== null || panelOpen || sortOpen || metricsSettingsOpen || groupsOf(filters).length > 0 || parsePropertySort(filters.sort) !== null, catalogFetcher);
  const selectedProps = useMemo(() => (catalog.state.phase === 'ready' ? sanitizeSelected(storedProps, catalog.state.index) : storedProps), [catalog.state, storedProps]);
  const applyProps = roleLayout.apply;
  // 通話が終わったが、まだ読み直していない案件 (次に開くときサーバのキャッシュを使わずに読む)
  const [staleDeals, setStaleDeals] = useState<ReadonlySet<string>>(() => new Set());
  const freshLoaded = useCallback((id: string) => {
    setStaleDeals(prev => {
      if (!prev.has(id)) return prev;
      const next = new Set(prev);
      next.delete(id);
      return next;
    });
  }, []);
  // 案件の詳細は、表示中の項目に架電結果の入力欄の項目を足して読む (入力欄が今の値を使う。同じ 1 回の読み取り)
  const detailProps = useMemo(() => {
    const withResult = withResultProps(storedProps);
    return catalog.state.phase === 'ready' ? sanitizeSelected(withResult, catalog.state.index) : withResult;
  }, [catalog.state, storedProps]);
  const detail = useDealDetail(detailId, mode, detailFetcher, detailProps, staleDeals, freshLoaded);
  // 先読み: 開いた案件の詳細が届いたら次の 1 行、行にポインタ・フォーカスを 200ms 置いたらその行 (同時に 1 本。表示は変えず画面のキャッシュに入れるだけ)
  const prefetchDetail = useDetailPrefetch(mode, detailFetcher, detailProps, staleDeals);
  const prefetchRef = useRef(prefetchDetail);
  useEffect(() => { prefetchRef.current = prefetchDetail; });
  const selectedRef = useRef<string | null>(null);
  useEffect(() => { selectedRef.current = selectedId; });
  const hoverTimer = useRef<number | null>(null);
  const hoverEnd = useCallback(() => { if (hoverTimer.current !== null) { window.clearTimeout(hoverTimer.current); hoverTimer.current = null; } }, []);
  const hoverStart = useCallback((id: string) => {
    hoverEnd();
    // 選んでいる行は先読みしない (矢印キーで動いたときは、すぐ後に本読みが始まる)
    hoverTimer.current = window.setTimeout(() => { hoverTimer.current = null; if (selectedRef.current !== id) prefetchRef.current(id); }, HOVER_PREFETCH_DELAY_MS);
  }, [hoverEnd]);
  useEffect(() => hoverEnd, [hoverEnd]);
  const nextPrefetched = useRef<string | null>(null);
  const loadedDealId = detail.state.phase === 'ready' && !detail.state.refreshing ? detail.state.data?.deal.id ?? null : null;
  useEffect(() => {
    if (loadedDealId === null || loadedDealId !== detailId) return;
    const doneKey = `${mode}|${loadedDealId}`;
    if (nextPrefetched.current === doneKey) return;
    const at = state.items.findIndex(i => i.deal_id === loadedDealId);
    const next = at >= 0 ? state.items[at + 1] : undefined;
    nextPrefetched.current = doneKey;
    if (next && prefetchRef.current(next.deal_id) === 'busy') nextPrefetched.current = null;
  }, [loadedDealId, detailId, mode, state.items]);
  // 項目の一覧を読み終える前に送った項目に、一覧に無いもの (HubSpot で隠された・消された項目) があると 400 invalid_properties になる。
  // 一覧を読み終えると一覧に無い項目を外して読み直すので、その間は失敗を出さずに「読み込み中」とする
  const detailState = useMemo(() => (detail.state.phase === 'error' && detail.state.errorKind === 'invalid_properties' && catalog.state.phase === 'loading'
    ? { ...detail.state, phase: 'loading' as const, message: '' } : detail.state), [detail.state, catalog.state.phase]);
  // Zoom Phone は常駐 (案件を切り替えても作り直さない)。架空サンプルでは出さず、発信もしない
  const { zoom, iframeRef } = useZoomPhone(mode === 'live', zoomOptions);
  // Zoom の枠は右から開く引き出し。閉じている間も iframe は画面の外に置いたまま (発信の依頼は届く)
  const [drawerOpenRaw, setDrawerOpen] = useState(loadDrawerOpen);
  const drawerOpen = drawerOpenRaw && mode === 'live';
  const drawerRef = useRef<HTMLDivElement | null>(null);
  // 開け閉めの後にフォーカスを移す先 (利用者が開けたときは枠の中へ、閉じたときは「Zoom」ボタンへ)
  const focusAfterToggle = useRef<'drawer' | 'toggle' | null>(null);
  const openZoom = useCallback(() => { focusAfterToggle.current = 'drawer'; setDrawerOpen(true); saveDrawerOpen(true); }, []);
  const closeZoom = useCallback(() => { focusAfterToggle.current = 'toggle'; setDrawerOpen(false); saveDrawerOpen(false); }, []);
  // 自動で開く (Zoom が応答しない・一度も応答していない)。フォーカスは奪わず、選んだ開け閉めとしても残さない
  const autoOpenZoom = useCallback(() => { setDrawerOpen(true); }, []);
  useEffect(() => {
    const target = focusAfterToggle.current;
    focusAfterToggle.current = null;
    if (target === 'drawer' && drawerOpen) drawerRef.current?.querySelector<HTMLElement>('.zp-close')?.focus();
  }, [drawerOpen]);
  // 発信したのに Zoom が応答しないときは枠を開く (サインインやアプリの起動が要る)
  const [seenStalled, setSeenStalled] = useState(false);
  if (zoom.stalled !== seenStalled) {
    setSeenStalled(zoom.stalled);
    if (zoom.stalled) setDrawerOpen(true);
  }
  const listRef = useRef<HTMLUListElement | null>(null);
  const scrollSelectedRow = useRef(false);
  // 記録して次へで移った案件 (その入力欄が開いたら結果のボタンへフォーカスする)
  const [focusFormFor, setFocusFormFor] = useState<string | null>(null);
  // 画面全体の読み上げ欄 (入力欄は案件ごとに作り直すので外に置く)。同じ文言でも読み上げ直すよう n を変える
  const [announcement, setAnnouncement] = useState<{ text: string; n: number }>({ text: '', n: 0 });
  const announce = useCallback((text: string) => { setAnnouncement(a => ({ text, n: a.n + 1 })); }, []);

  // 架電結果の下書き (案件ごと、このタブの sessionStorage に残す。HubSpot には送らない)
  // 保存した人 (ログイン中のメールアドレス) も一緒に残し、その人にだけ戻す (共用の PC で、同じタブで別の人がログインし直しても前の人のメモを見せない)。
  // 誰がログインしているか分かった時点で 1 回読み、書き込めるかを試す。以後は変えるたびに書いた結果で更新する。
  // 残せなかったら (誰か分からないときも) 画面に赤で出す (headless-crm-design §12。保存できたように見せない)
  const currentUser = useCurrentUser(userFetcher);
  const canRank = currentUser.phase === 'ready' && currentUser.canRank;
  const storeOwner = currentUser.phase === 'ready' ? currentUser.email : currentUser.phase === 'error' ? null : undefined;
  const [{ store, persistFailed, loadedFor }, setPersisted] = useState<{ store: DraftStore; persistFailed: boolean; loadedFor: string | null | undefined }>(
    () => ({ store: emptyStore(), persistFailed: false, loadedFor: undefined }));
  if (storeOwner !== loadedFor) {
    if (storeOwner === null) setPersisted(p => ({ ...p, persistFailed: true, loadedFor: null }));
    else if (storeOwner !== undefined) {
      const initial = loadStore(sessionStorageOrNull(), storeOwner);
      setPersisted({ store: initial, persistFailed: !saveStore(sessionStorageOrNull(), initial, storeOwner), loadedFor: storeOwner });
    }
  }
  const storeReady = loadedFor !== undefined;
  const commitStore = (next: DraftStore) => {
    setPersisted({ store: next, persistFailed: loadedFor === null || loadedFor === undefined || !saveStore(sessionStorageOrNull(), next, loadedFor), loadedFor });
  };
  const [formCollapsed, setFormCollapsed] = useState(false);
  // 一覧の選んでいる行で Enter: 架電結果の入力を前に出し、結果のボタンへフォーカスを移す
  const [resultFocusN, setResultFocusN] = useState(0);
  const focusResultForm = useCallback(() => {
    dispatchLayout({ type: 'activate', panel: 'result' });
    setFormCollapsed(false);
    setResultFocusN(n => n + 1);
  }, []);
  useEffect(() => {
    if (resultFocusN === 0) return undefined;
    const id = requestAnimationFrame(() => {
      const form = document.querySelector<HTMLFormElement>('form[aria-label="架電結果の入力"]');
      (form?.querySelector<HTMLElement>('.rf-stage-buttons button:not([disabled]), .rf-stage select') ?? form?.querySelector<HTMLElement>('button.rf-record'))?.focus();
    });
    return () => { cancelAnimationFrame(id); };
  }, [resultFocusN]);
  useEffect(() => {
    const refresh = () => { setToday(todayJst(nowFn())); };
    const t = window.setTimeout(refresh, msUntilNextJstMidnight(nowFn()) + 1000);
    window.addEventListener('focus', refresh);
    document.addEventListener('visibilitychange', refresh);
    return () => { window.clearTimeout(t); window.removeEventListener('focus', refresh); document.removeEventListener('visibilitychange', refresh); };
  }, [today, nowFn]);
  const [formNotice, setFormNotice] = useState<{ dealId: string; text: string; tone?: 'info' | 'saved' | 'queued' } | null>(null);
  const defs = useResultDefinitions(mode, selectedId !== null, metadataFetcher);
  // どの案件の画面から発信したか (通話の終了を、その発信の通話についてだけ、その案件の入力欄に出す)
  const [dialedFor, setDialedFor] = useState<DialedFor | null>(null);
  if (dialedFor !== null && bindsToDial(dialedFor, zoom.call)) setDialedFor({ ...dialedFor, callId: zoom.call.callId });
  // 画面から発信した通話が終わったら、その案件の詳細はサーバのキャッシュ (60 秒) を使わずに読み直す。
  // 表示中ならすぐ (前の内容は出したまま)、別の案件を見ていれば次に開いたときに
  const endedDial = zoom.call.phase === 'ended' && dialedFor !== null && dialedFor.callId !== null
    && dialedFor.callId === zoom.call.callId ? dialedFor : null;
  const endedDialKey = endedDial === null ? null : `${endedDial.mode}|${endedDial.dealId}|${String(endedDial.callId)}`;
  const [seenEndedDial, setSeenEndedDial] = useState<string | null>(null);
  if (endedDialKey !== seenEndedDial) {
    setSeenEndedDial(endedDialKey);
    if (endedDial !== null) {
      if (endedDial.mode === mode && endedDial.dealId === detailId) detail.refresh();
      else setStaleDeals(prev => new Set(prev).add(endedDial.dealId));
    }
  }
  // 結果のボタンへフォーカスを移し終えた通話 (同じ通話で何度もフォーカスを奪わない)
  const [handledCall, setHandledCall] = useState<string | null>(null);
  const dialingStopped = detailState.phase === 'ready' && (Boolean(detailState.data?.deal.stop.prohibited_reason) || Boolean(detailState.data?.deal.stop.block_reason));
  const [loginPrompt, setLoginPrompt] = useState<{ restore: boolean } | null>(null);
  const [loginDone, setLoginDone] = useState(false);
  const busyNow = zoom.call.phase === 'ringing' || zoom.call.phase === 'connected';
  // ログインできた (Zoom が何か言ってきた): 枠を開けたのがこの案内なら閉じて画面へ戻す。発信はしない
  if (loginPrompt !== null && zoom.heard) {
    setLoginPrompt(null);
    setLoginDone(true);
    if (loginPrompt.restore) setDrawerOpen(false);
  }
  // 別の案件へ移ったら案内は消す
  const [noticeDeal, setNoticeDeal] = useState(detailId);
  if (noticeDeal !== detailId) { setNoticeDeal(detailId); setLoginDone(false); setLoginPrompt(null); }
  const loginNotice = loginPrompt !== null ? 'required' as const : loginDone ? 'done' as const : null;
  const zoomForDetail = useMemo<ZoomPhone>(() => ({
    ...zoom,
    loginNotice,
    dial: (raw: string | null | undefined): DialResult => {
      if (dialingStopped) return 'not_dialable';
      setLoginDone(false);
      // 読み込んでから Zoom が一度も何も言ってこない (ログインしていない可能性が高い) ときは、発信せずに Zoom のログイン画面 (枠) を開いて見せる。
      // ログインできたら枠を閉じて画面へ戻し (発信はしない)、もう一度発信を押してもらう
      if (!zoom.heard && zoom.embed !== 'timeout' && zoom.embed !== 'disabled' && toE164Jp(raw) !== null && !busyNow) {
        setLoginPrompt({ restore: !drawerOpen });
        autoOpenZoom();
        return 'login_required';
      }
      const r = zoom.dial(raw);
      if (r === 'sent' && detailId !== null) {
        setDialedFor({ dealId: detailId, mode, number: toE164Jp(raw), staleCallId: zoom.call.callId, callId: null });
      }
      return r;
    },
  }), [zoom, detailId, mode, autoOpenZoom, dialingStopped, loginNotice, busyNow, drawerOpen]);

  useEffect(() => () => { if (keyTimer.current !== null) window.clearTimeout(keyTimer.current); }, []);

  const select = useCallback((id: string, via: 'click' | 'key') => {
    const sel = { id, mode };
    setSelection(sel);
    setFocusFormFor(null);
    if (keyTimer.current !== null) { window.clearTimeout(keyTimer.current); keyTimer.current = null; }
    if (via === 'click') { setDetailSel(sel); return; }
    keyTimer.current = window.setTimeout(() => { keyTimer.current = null; setDetailSel(sel); }, KEY_SELECT_DELAY_MS);
  }, [mode]);
  // 行に渡すクリック時の選択 (同じ関数を渡し続け、行の描き直しを避ける)
  const selectByClick = useCallback((id: string) => { select(id, 'click'); }, [select]);

  function update(patch: Partial<QueueFilters>) {
    setFilters(prev => {
      const next = { ...prev, ...patch };
      return filtersKey(next) === filtersKey(prev) ? prev : next;
    });
  }

  // キーワードは入力が止まってから反映する (1 文字ごとに HubSpot を呼ばない)
  useEffect(() => {
    const t = window.setTimeout(() => { update({ q: qDraft }); }, 400);
    return () => { window.clearTimeout(t); };
  }, [qDraft]);

  // 条件を URL に残す (再読み込みで復元)。履歴は増やさない。
  // 「やること」から開いた取引は、ほかの取引を選ぶまで残す (保存するビューの条件には入れない)
  // 「やることへ戻る」の印も残す (読み込み直しても戻れる)
  const linkedOpen = linked !== null && selectedId === linked.id ? `deal=${linked.id}` : '';
  useEffect(() => {
    if (initialSearch !== undefined || winback || recall) return;
    try { window.history.replaceState(null, '', viewSearch([currentQuery, linkedOpen, fromFlow ? 'back=flow' : ''].filter(Boolean).join('&'), selectedViewId(search), mode === 'fixture') || window.location.pathname); } catch { /* URL を書けない環境では何もしない */ }
  }, [currentQuery, linkedOpen, fromFlow, search, mode, initialSearch, winback, recall]);

  // 「条件をクリア」はパイプラインを残す (選んだパイプラインの中で条件だけ戻す)
  const hasConditions = useMemo(() => filtersKey(filters) !== filtersKey({ ...DEFAULT_FILTERS, pipeline: filters.pipeline }), [filters]);
  const pipelines = useQueuePipelines(mode, pipelinesFetcher);
  const metricPipelines = useQueuePipelines(mode, undefined, true, metricsSettingsOpen);
  const pipeline = pipelines.pipelines.find(p => p.id === filters.pipeline) ?? findPipeline(filters.pipeline);
  // 所有者の既定 (条件の owner が '' のとき、サーバが実際に使った所有者 = 管理者は all、それ以外は me)。
  // 条件を変えて読み直している間は応答が空になるので、同じモードで分かった値を覚えておく (選択欄がちらつかないように)
  const [seenOwner, setSeenOwner] = useState<{ mode: QueueMode; owner: string } | null>(null);
  if (state.last !== null && filters.owner === '' && (seenOwner?.mode !== mode || seenOwner.owner !== state.last.scope.owner)) {
    setSeenOwner({ mode, owner: state.last.scope.owner });
  }
  const effectiveOwner = seenOwner?.mode === mode ? seenOwner.owner : null;
  // 所有者の一覧は CRM の利用者全員が使える。実データでは HubSpot、架空サンプルでは架空の一覧
  const owners = useOwners(true, mode === 'fixture' ? fixtureOwnersFetch : (ownersFetcher ?? liveOwnersFetch));
  const ownerNames = useMemo(() => ownerNameMap(owners.state.phase === 'ready' ? owners.state.owners : []), [owners.state]);
  const meOwnerId = owners.state.phase === 'ready' ? owners.state.meId : null;
  // 見ている人の HubSpot のチーム (架電結果の入力欄の組を決める。分からなければ取引のパイプラインで決める)
  const meTeams = owners.state.phase === 'ready' ? owners.state.owners.find(o => o.id === meOwnerId)?.teams ?? null : null;
  const ownerChoices = useMemo<OwnerChoices>(() => ({ state: owners.state, meId: meOwnerId, reload: owners.reload }), [owners.state, owners.reload, meOwnerId]);
  const needsOwnerPick = state.phase === 'error' && state.errorKind === 'owner_not_resolved';
  const recallSummary = recallSummaryOf(state.partial);
  /** つながりやすさの点を作った日 (点順で並べたときだけ) */
  const scoredOn = state.items.find(i => i.contact_score)?.contact_score?.built_on ?? null;
  const notes = [...partialNotes(state.partial), ...winbackExcludedNotes(state.partial), ...recallNotes(recallSummary)];
  const total = state.total;
  // 一覧を下端近くまでスクロールしたら続きを自動で読む (読み込み中・失敗中・続きなしは読まない)
  const listScrollRef = useRef<HTMLDivElement | null>(null);
  const sentinelRef = useRef<HTMLDivElement | null>(null);
  useAutoLoadMore(listScrollRef, sentinelRef,
    state.phase === 'ready' && state.nextCursor !== null && !state.loadingMore && state.moreError === null,
    state.nextCursor, state.reqId, loadMore);
  // 条件を変えて取り直したら一覧の枠を先頭に戻す (前の一覧の下端の位置のままだと、スクロールしていないのに続きを読んでしまう)
  useEffect(() => { if (listScrollRef.current) listScrollRef.current.scrollTop = 0; }, [state.reqId]);
  const propertyGroups = groupsOf(filters);
  const chips: ConditionChip[] = [...conditionChips(filters, ownerNames, pipeline), ...propertyGroups.flatMap((cs, group) => [
    ...(group > 0 ? [{ key: `or-${String(group)}`, label: 'または', clear: {}, separator: true }] : []),
    ...cs.map((c, i) => ({
      key: `property-${String(group)}-${String(i)}`, label: conditionLabel(c, catalog.state.phase === 'ready' ? catalog.state.index.deals.get(c.property)?.prop : undefined),
      clear: groupPatch(propertyGroups.map((g, n) => n === group ? g.filter((_, j) => j !== i) : g).filter(g => g.length > 0)),
    })),
  ])];
  const detailCount = groupsOf(filters).reduce((n, g) => n + g.length, 0) + (filters.stages.length > 0 ? 1 : 0) + (filters.nextFrom || filters.nextTo ? 1 : 0) + (filters.lastFrom || filters.lastTo ? 1 : 0);

  /** パイプラインの切り替え: ステージの選択は既定 (すべて) に戻し、先頭から読み直す */
  function changePipeline(id: string) {
    setFilters(prev => (prev.pipeline === id && selectedPipelineIds(prev).length===1 ? prev : withPipeline(prev, id)));
  }
  /** モードの切り替え: そのモードで選べないパイプラインは既定に戻す (架空のパイプラインを実データに送らない) */
  function switchMode(next: QueueMode) {
    setMode(next);
    if (selectedPipelineIds(filters).some(id=>!pipelinesFor(next).some(p=>p.id===id))) changePipeline(DEFAULT_PIPELINE_ID);
  }
  function removeChip(c: ConditionChip) {
    if (c.clear.q !== undefined) setQDraft('');
    update(c.clear);
  }
  function clearAll() { setQDraft(''); setFilters(prev => ({ ...DEFAULT_FILTERS, pipeline: prev.pipeline })); }

  // 一覧にフォーカスがあるとき、上下の矢印キーで選択を移す
  function onListKey(e: React.KeyboardEvent<HTMLUListElement>) {
    // 選んでいる行で Enter: 架電結果の入力を前に出して結果のボタンへ (まだ選んでいない行の Enter は、行のボタンの既定どおり選ぶだけ)
    if (e.key === 'Enter') {
      const t = e.target;
      if (state.phase !== 'ready' || !(t instanceof HTMLButtonElement) || t.getAttribute('aria-pressed') !== 'true' || selectedId === null) return;
      e.preventDefault();
      focusResultForm();
      return;
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    if (state.phase !== 'ready' || state.items.length === 0) return;
    e.preventDefault();
    const items = state.items;
    // 行のボタンは 1 回だけ集める (行ごとに一覧全体を探さない)
    const buttons = Array.from(listRef.current?.querySelectorAll<HTMLButtonElement>('.cq-row-button') ?? []);
    const focused = buttons.findIndex(b => b === document.activeElement);
    const cur = focused !== -1 ? focused : items.findIndex(i => i.deal_id === selectedId);
    const step = e.key === 'ArrowDown' ? 1 : -1;
    const nextIdx = cur === -1 ? (step === 1 ? 0 : items.length - 1) : Math.min(items.length - 1, Math.max(0, cur + step));
    const target = items[nextIdx];
    if (!target) return;
    if (target.deal_id !== selectedId) select(target.deal_id, 'key');
    // キーボードで最後の行まで来たら、続きを読み足す (失敗中は「再試行」で読む)
    if (nextIdx === items.length - 1 && step === 1 && state.nextCursor && !state.loadingMore && !state.moreError) loadMore();
    const btn = buttons[nextIdx];
    btn?.focus();
    if (typeof btn?.scrollIntoView === 'function') btn.scrollIntoView({ block: 'nearest' });
  }

  const isRecorded = useCallback((id: string) => store.recorded[draftKey(mode, id)] === true, [store, mode]);
  const selKey = selectedId !== null ? draftKey(mode, selectedId) : null;
  const draft: ResultDraft = (selKey !== null ? store.drafts[selKey] : undefined) ?? emptyResultDraft();
  const endedCall = zoom.call.phase === 'ended' && dialedFor !== null && dialedFor.mode === mode && dialedFor.dealId === selectedId
    && dialedFor.callId !== null && dialedFor.callId === zoom.call.callId ? zoom.call : null;
  // 一覧が表示されていない (読み込み中・失敗) か、条件を変えて選んだ案件がいまの一覧から外れた。
  // どちらも記録はさせない (一覧で見えない案件を記録して次へ進まない。次の案件を一覧から選べない)
  const listReady = state.phase === 'ready';
  const offList = listReady && selectedId !== null && !state.items.some(i => i.deal_id === selectedId);
  const recordBlockedNotice = !listReady
    ? (state.phase === 'loading' ? '一覧を読み込み中です。一覧が表示されてから記録してください。' : '一覧を表示できていないため記録できません。一覧を表示してから記録してください。')
    : offList ? 'この案件はいまの一覧にありません(条件で外れました)。記録するには一覧に戻してください。' : null;
  // 発信した案件に結果を記録した後の通話 (別の案件に移っても「結び付いていない」とは言わない)
  const callRecorded = zoom.call.phase === 'ended' && dialedFor !== null && dialedFor.mode === mode && dialedFor.callId !== null
    && dialedFor.callId === zoom.call.callId && isRecorded(dialedFor.dealId);
  // Zoom の通話中にデータを切り替えると枠が外れて通話が切れるので、切り替えさせない
  const inCall = zoom.call.phase === 'ringing' || zoom.call.phase === 'connected';
  // 「架ける番号」の下に出す通話の様子。呼び出し中・通話中はどの案件でも出す (電話は 1 つ)。
  // 発信の待ち・失敗と終わった通話は、その案件から発信したものだけ
  const dialedHere = dialedFor !== null && dialedFor.mode === mode && dialedFor.dealId === selectedId;
  const waitingDial = dialedHere && dialedFor.callId === null;
  const callBar = useMemo<CallBarInfo | null>(() => {
    const c = zoom.call;
    if (c.phase === 'ringing') return { kind: 'ringing', number: c.number, inbound: c.direction !== null && c.direction !== 'outbound' };
    if (c.phase === 'connected') return { kind: 'connected', number: c.number, connectedAt: c.connectedAt };
    if (waitingDial && zoom.stalled) return { kind: 'failed' };
    if (waitingDial && zoom.pending !== null) return { kind: 'dialing', number: zoom.pending.number };
    if (endedCall !== null) return { kind: 'ended', talkSeconds: endedCall.talkSeconds, result: endedCall.result };
    return null;
  }, [zoom.call, zoom.stalled, zoom.pending, waitingDial, endedCall]);

  function changeDraft(d: ResultDraft) {
    if (selKey === null || selectedId === null) return;
    commitStore(putDraft(store, selKey, d));
  }
  function clearDraft() {
    if (selKey === null) return;
    commitStore(clearDraftEntry(store, selKey));
    setFormNotice(null);
  }
  // 記録して次へ: HubSpot に保存できた (緑・黄) ら、保存済みの印を付けて下書きを消し、一覧で次の未記録の案件を選ぶ。
  // 保存できなかった (赤) ときは入力欄が止まるので、ここは呼ばれない
  function onResultSaved(kind: ResultSaved) {
    if (selKey === null || selectedId === null) return;
    // 保存はできているので、送っている間に一覧が読み直しになっても印は付ける (次へ進むのは一覧が表示されているときだけ)
    if (kind !== 'none') commitStore(markRecorded(store, selKey));
    if (!listReady || offList) return;
    const ids = state.items.map(i => i.deal_id);
    const next = nextUnrecorded(ids, selectedId, id => id === selectedId || isRecorded(id));
    const name = state.items.find(i => i.deal_id === selectedId)?.company?.name ?? 'この架電先';
    const done = kind === 'saved' ? `${name} を HubSpot に保存しました。`
      : kind === 'queued' ? `${name} を一時保存しました(HubSpot につながり次第、自動で反映します)。`
        : `${name} は変更が無いため、保存せずに進みました。`;
    const tone = kind === 'saved' ? 'saved' as const : kind === 'queued' ? 'queued' as const : 'info' as const;
    if (next === null) {
      // 続きのページがあるときは、一覧が終わったと読まれないよう続きの出し方も書く
      const none = state.nextCursor
        ? '表示中の一覧に未記録の架電先はありません。一覧を下へスクロールすると続きが表示されます。'
        : '表示中の一覧に未記録の架電先はありません。';
      setFormNotice({ dealId: selectedId, text: `${done}${none}`, tone });
      announce(`${done}${none}`);
      return;
    }
    setFormNotice({ dealId: next, text: `前の架電先: ${done}`, tone });
    announce(`${done}次の架電先を表示しています。`);
    select(next, 'click');
    // 次の案件の入力欄が開いたら、ステージのボタンへフォーカスする (続けてキーボードで入力できるように)
    setFocusFormFor(next);
    scrollSelectedRow.current = true;
  }
  // 記録して次へで選び直したら、一覧の選んだ行を見える位置まで送る (フォーカスは入力欄の結果のボタンへ)
  useEffect(() => {
    if (!scrollSelectedRow.current) return;
    scrollSelectedRow.current = false;
    const btn = listRef.current?.querySelector<HTMLButtonElement>('.cq-row-button[aria-pressed="true"]');
    if (typeof btn?.scrollIntoView === 'function') btn.scrollIntoView({ block: 'nearest' });
  }, [selectedId]);

  const waitingKey = selectedId !== null && selectedId !== detailId;
  // 「求人検索・リンク先」パネルの中のタブ (求人検索 / ホームページ / 求人票 / 開いたリンク)。案件を選び直したら開いたリンクは閉じる
  const loadedData = !waitingKey && detailState.phase === 'ready' && detailState.data?.deal.id === selectedId ? detailState.data : null;
  // 項目の書き換え。保存した値は、読み直した詳細に切り替わるまで仮に重ねて表示する
  const baseWriteApi = writeApi ?? (mode === 'fixture' ? fakeWriteApi : liveWriteApi);
  // 書き込みを送ったら、その案件の画面のキャッシュを捨てる (サーバのキャッシュも書き込みで捨てられる。古い値を先に見せない)
  const effectiveWriteApi = useMemo<WriteApi>(() => ({
    ...baseWriteApi,
    patchDeal: (id, body) => { dropDealEverywhere(id); return baseWriteApi.patchDeal(id, body); },
  }), [baseWriteApi]);
  // 保存に成功した操作 (記録して次へ・項目の編集・ステージの移動のすべて) の内容を、いまの一覧の条件と比べる。
  // 外れたと言い切れるときだけ一覧から外し、判定できないときは残す。外れた案件が条件に戻る編集は、戻す
  const catalogIndexForDrop = catalog.state.phase === 'ready' ? catalog.state.index : null;
  const itemsRef = useRef(rawState.items);
  useEffect(() => { itemsRef.current = rawState.items; });
  /** 架電禁止・ブロックの印やステージを変えたら、同じ会社のほかの行の注意も読み直す */
  function refreshNotices(req: SaveRequest) {
    if (req.stage || req.changes.some(c => NOTICE_PROPS.has(c.name))) companyNotices.refresh();
  }
  function onWrittenDeal(req: SaveRequest) {
    refreshNotices(req);
    const item = itemsRef.current.find(i => i.deal_id === req.dealId);
    if (!item || winback || recall) return;
    const props: Record<string, string | null> = {};
    for (const ch of req.changes) if (ch.object === 'deal') props[ch.name] = ch.value;
    const left = leavesQueue({ props, stage: req.stage ? { pipeline_id: req.stage.pipeline_id, stage_id: req.stage.stage_id } : undefined }, {
      filters, mode, today, meOwnerId, currentStageId: item.stage_id,
      kindOf: name => catalogIndexForDrop?.deals.get(name)?.prop.property_type ?? null,
    });
    setDroppedRaw(prev => {
      const base = prev.scope === droppedScope ? prev.ids : EMPTY_IDS;
      if (left === base.has(req.dealId)) return prev.scope === droppedScope ? prev : { scope: droppedScope, ids: base };
      const ids = new Set(base);
      if (left) ids.add(req.dealId); else ids.delete(req.dealId);
      return { scope: droppedScope, ids };
    });
  }
  const crmWrite = useCrmWrite({
    dealId: detailId, api: effectiveWriteApi, pollIntervalMs: writePollMs,
    onSaved: id => { if (id === detailId) detail.refresh(); },
    onWritten: onWrittenDeal, onReflected: refreshNotices,
  });
  const loadWriteValues = useCallback(async (id: string, defs: readonly FieldDef[]) => {
    const names = (o: FieldDef['object']) => defs.filter(d => d.object === o).map(d => d.name);
    const props: SelectedProps = { deals: names('deal'), contacts: names('contact'), companies: names('company') };
    const fetchDetail = detailFetcher ?? (mode === 'fixture' ? fixtureDetailFetch : liveDetailFetch);
    const r = await fetchDetail(id, new AbortController().signal, props, { fresh: true });
    if (!r.ok) throw new Error('detail');
    const out: Record<string, string | null> = {};
    for (const d of defs) out[d.name] = (d.object === 'deal' ? r.data.selected.deal : d.object === 'contact' ? r.data.selected.contact : r.data.selected.company)[d.name] ?? null;
    return out;
  }, [detailFetcher, mode]);
  const writeBindings = useWriteBindings({
    write: crmWrite, dealId: detailId, data: loadedData, index: catalog.state.phase === 'ready' ? catalog.state.index : null,
    ownerNames, meOwnerId, loadValues: loadWriteValues,
  });
  const shownData = writeBindings.view;
  const [searchMode, setSearchMode] = useSearchMode();
  // 詳細を読み込む前でも、選んだ行の番号・会社名で求人検索を先に開く (詳細が届いて同じ URL なら読み直さない)
  const selectedRow = selectedId === null ? null : state.items.find(i => i.deal_id === selectedId) ?? null;
  const fixedLinks = useMemo(() => (shownData !== null ? dealFixedLinks(shownData, searchMode) : waitingFixedLinks(selectedRow, searchMode, WAITING_NOTE)), [shownData, searchMode, selectedRow]);
  const center = useCenterTabs(selectedId === null ? null : `${mode}:${selectedId}`, fixedLinks);
  // 通話が終わったら「架電結果の入力」を前に出す (どの列に置いていても。リンクのタブは閉じない)
  const endedKey = endedCall === null ? null : (endedCall.callId ?? 'ended');
  const [seenEnded, setSeenEnded] = useState<string | null>(null);
  if (endedKey !== seenEnded) {
    setSeenEnded(endedKey);
    if (endedKey !== null) dispatchLayout({ type: 'activate', panel: 'result' });
  }
  // リンクを開いたら「求人検索・リンク先」パネルを前に出す
  const centerOpen = center.open;
  const openLinkInPanel = useCallback((url: string, label?: string) => {
    centerOpen(url, label);
    dispatchLayout({ type: 'activate', panel: 'links' });
  }, [centerOpen]);
  // 「前回 …」の行から活動ログのタブを前に出す (別の列に置いていてもそのタブが前に出る)
  const openActivity = useCallback(() => { dispatchLayout({ type: 'activate', panel: 'activity' }); }, []);
  const layoutDispatch = useCallback((a: DockAction) => { dispatchLayout(a); }, []);
  // 「求人検索・リンク先」を置き場全体に広げる (Esc か「戻す」で戻る)。列を重ねるだけなので枠の中のページは読み直さない。
  // 同じ列で別のタブを前に出した・架電先の選択を外したときは戻す
  const [maxLinks, setMaxLinks] = useState(false);
  const linksFront = layout.columns[columnOf(layout, 'links')].active === 'links';
  if (maxLinks && (!linksFront || selectedId === null)) setMaxLinks(false);
  useEffect(() => {
    if (!maxLinks) return;
    // メニュー・Zoom の枠が Esc を使ったとき (preventDefault 済み) は戻さない
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape' && !e.defaultPrevented) { e.preventDefault(); setMaxLinks(false); } };
    document.addEventListener('keydown', onKey);
    return () => { document.removeEventListener('keydown', onKey); };
  }, [maxLinks]);
  // 不通時チェック・ブロック理由は、入力欄と同じ HubSpot の表示ラベルで出す (定義を読めていなければ値のまま)
  const stopLabel = useMemo<StopLabel>(() => {
    if (defs.state.phase !== 'ready') return rawStopLabel;
    const d = defs.state.defs;
    return (p, v) => optionLabel(d[p], v);
  }, [defs.state]);
  const closeToolbar = useCallback(() => { setPanelOpen(false); setSortOpen(false); }, []);
  const summaryOwner = filters.owner || effectiveOwner;
  const toolbarSummary = [
    selectedPipelineIds(filters).map(id => { const p = pipelines.pipelines.find(p => p.id === id) ?? findPipeline(id); return p ? pipelineName(p) : 'パイプラインを確認'; }).join('、'),
    filters.target === 'all' ? 'すべての取引' : '架電対象だけ',
    summaryOwner === 'all' ? '全員分' : summaryOwner ? ownerScopeLabel(summaryOwner, ownerNames) : '担当を確認中',
    filters.sort === 'default' ? '標準' : sortsFor(filters, canRank).find(s => s.value === filters.sort)?.label ?? `${catalog.state.phase === 'ready' ? catalog.state.index.deals.get(parsePropertySort(filters.sort)?.property ?? '')?.prop.label ?? '選んだ項目' : '選んだ項目'} ${parsePropertySort(filters.sort)?.direction === 'desc' ? '降順' : '昇順'}`,
    filters.q.trim() ? `検索「${filters.q.trim()}」` : '',
    filters.due === 'today' ? '次回日が来たものだけ' : '',
    detailCount > 0 ? `詳細条件 ${String(detailCount)}` : '',
    viewName !== null ? `ビュー: ${viewName}` : '',
  ].filter(Boolean).join(' · ');
  const anyFocusable = state.items.some(i => i.deal_id === selectedId);

  // 詳細を読み込む間は、一覧の行がすでに持っている値で見出しを出す (詳細が届いたら入れ替える)
  const previewItem = selectedId !== null && (waitingKey || detailState.phase === 'loading') ? state.items.find(i => i.deal_id === selectedId) ?? null : null;
  const previewOwner = previewItem?.owner_id ? ownerNames.get(previewItem.owner_id) : undefined;
  const detailPhase = waitingKey ? 'waiting' : detailState.phase;
  const placeholder = panelPlaceholder(selectedId !== null, detailPhase);
  const panels: Record<PanelId, React.ReactNode> = {
    queue: <>
        <section className="cq-col cq-list-col" aria-label="架電先の一覧" aria-busy={state.phase === 'loading'}>
          <div className="cq-list-head">
            {state.phase === 'ready' && <p className="cq-count" role="status" data-testid="queue-count"
              title={total !== null ? [(filters.target==='all'?'条件に合うすべての取引の件数です。':QUEUE_TOTAL_NOTE), `(${filters.target==='all'?'条件に合う取引の総数':QUEUE_TOTAL_NOTE_SHORT})`].join(' ') : undefined}>{queueCountText(total, state.items.length, droppedCount)}
              {total !== null && <span className="cq-info" data-glyph="ⓘ" aria-hidden="true" />}</p>}
            {state.phase === 'ready' && mode === 'live' && !winback && !recall && <button type="button" className="cq-btn cq-breakdown-btn" data-testid="open-stage-breakdown"
              title="いまの条件に合う取引が、どのステージに何件いるか（未済の残りと日ごとの推移）" onClick={() => { setBreakdownOpen(true); }}>ステージの内訳</button>}
            {breakdownOpen && <StageBreakdownDialog filters={filters} onClose={() => { setBreakdownOpen(false); }} />}
            {state.phase === 'ready' && notes.length > 0 && <details className="cq-notes-mini" role="status" data-testid="queue-notes"><summary title="一部の情報が欠けています" aria-label={`一部の情報が欠けています(${String(notes.length)} 項目)`}><span aria-hidden="true">⚠{notes.length}</span></summary>
              <div className="cq-notes-pop"><strong>一部の情報が欠けています</strong><small>（{notes.length} 項目）</small><ul>{notes.map(n => <li key={n}>{n}</li>)}</ul></div></details>}
            {mode === 'live' && !winback && state.last !== null && <p className="cq-scope-note cq-info" data-testid="scope-note" tabIndex={0}
              title={[`所有者: ${ownerScopeLabel(state.last.scope.owner, ownerNames)} を表示中`, ownerScopeTitle(state.last.scope.owner, ownerNames), 'HubSpot の全件から、上の所有者の選択で切り替えられます'].filter(Boolean).join('。')}>
              <span className="cq-sr-only">所有者: {ownerScopeLabel(state.last.scope.owner, ownerNames)} を表示中</span><span data-glyph="ⓘ" aria-hidden="true" className="cq-glyph" /></p>}
          </div>
          <div className="cq-list-scroll" ref={listScrollRef}>
            {state.phase === 'invalid' && <div className="cq-notice cq-error" role="alert"><strong>条件を確認してください</strong>
              <ul>{state.invalid.map(m => <li key={m}>{m}</li>)}</ul></div>}
            {state.phase === 'loading' && <p role="status" className="cq-loading">読み込み中…</p>}
            {state.phase === 'unauthorized' && <div className="cq-notice cq-error" role="alert"><strong>表示できません</strong><p>{state.message}</p>
            </div>}
            {state.phase === 'error' && needsOwnerPick && <div className="cq-notice cq-warn" role="status" data-testid="owner-pick-prompt">
              <strong>所有者を選んでください</strong><p>{state.message}</p></div>}
            {state.phase === 'error' && !needsOwnerPick && <div className="cq-notice cq-error" role="alert"><strong>取得できませんでした</strong><p>{state.message}</p>
              {state.errorKind !== 'condition_limit' && <button type="button" onClick={reload}>再試行</button>}</div>}

            {state.phase === 'ready' && <>
              {state.last?.truncated && <div className="cq-notice cq-warn" role="status">HubSpot の検索は 1 万件までしか取得できないため、これより先は表示できません。条件を絞ってください。</div>}
              {state.items.length === 0 && <div className="cq-notice cq-empty">
                {state.nextCursor ? <p>このページには表示できる行がありません。{state.loadingMore ? '続きを読み込んでいます。' : <>続きを読み込んでください。 <button type="button" className="cq-btn" onClick={loadMore}>続きを読み込む</button></>}</p>
                  : hasConditions ? <><strong>条件に一致する架電先がありません</strong><p>条件を変えるか、クリアしてください。</p>
                    <button type="button" onClick={clearAll}>条件をクリア</button></>
                    : (state.partial?.winback?.unread ?? 0) > 0 ? <><strong>{WINBACK_UNREAD_EMPTY}</strong> <button type="button" className="cq-btn" onClick={reload}>読み直す</button></>
                    : <><strong>{winback ? '再契約の先はありません' : recall ? RECALL_EMPTY : 'いま架電キューに出ている架電先はありません'}</strong></>}</div>}
              {scoredOn && <p className="crm-muted" data-testid="queue-score-built">つながりやすさの点は {md(scoredOn)} に作ったものです</p>}
              {state.items.length > 0 && <ul className="cq-list" aria-label="架電キュー" ref={listRef} onKeyDown={onListKey}>
                {state.items.map((item, i) => { const head = recall ? recallHeadAt(state.items, i, recallSummary?.daily_limit ?? null) : null; return <Fragment key={item.deal_id}>{head !== null
                  && <li className="cq-section-head" data-testid="recall-section">{RECALL_SECTION_LABELS[head]}</li>}<QueueRow item={item}
                  selected={item.deal_id === selectedId} focusable={anyFocusable ? item.deal_id === selectedId : i === 0}
                  recorded={isRecorded(item.deal_id)} leaving={item.deal_id === leavingId} unsaved={persistFailed} stopLabel={stopLabel}
                  onSelect={selectByClick} onHoverStart={hoverStart} onHoverEnd={hoverEnd} notice={winback ? null : companyNotices.of(item.deal_id)} catalogIndex={catalog.state.phase === 'ready' ? catalog.state.index : null} ownerName={item.owner_id ? ownerNames.get(item.owner_id) : undefined} /></Fragment>; })}</ul>}
              {/* 続きの自動読み込みの目印 (下端の手前に入ったら読む) */}
              {state.nextCursor && <div ref={sentinelRef} className="cq-load-sentinel" aria-hidden="true" data-testid="queue-load-sentinel" />}
              {state.loadingMore && <p role="status" className="cq-more-status">読み込み中…</p>}
              {state.moreError && !state.loadingMore && <p role="alert" className="cq-more-status cq-more-error" title={state.moreError.message}>
                読み込めませんでした{' '}
                {state.moreError.kind === 'cursor_mismatch'
                  ? <button type="button" className="cq-link" onClick={reload}>最初から読み直す</button>
                  : <button type="button" className="cq-link" onClick={loadMore}>再試行</button>}</p>}
              {!state.nextCursor && state.items.length > 0 && <p className="cq-more-status cq-end">すべて表示しました（{state.items.length.toLocaleString('ja-JP')} 件）</p>}
            </>}
          </div>
        </section>
    </>,
    properties: <PropertyPanel roleLayout={roleLayout} catalog={catalog.state} onReloadCatalog={catalog.reload} selection={selectedProps} onApply={applyProps}
      data={shownData} placeholder={placeholder} ownerNames={ownerNames} hasSelection={selectedId !== null} write={writeBindings.panel} />,
    overview: <section className="cq-col cq-detail" aria-label="選んだ架電先の詳細">
      {waitingKey ? <div className="cq-detail-scroll">{previewItem ? <RowPreview item={previewItem} ownerName={previewOwner} /> : <p role="status" className="cq-loading">詳細を読み込み中…</p>}</div>
        : <DealOverview onOpenActivity={openActivity} state={detailState} reload={detail.reload} refresh={detail.refresh} zoom={zoomForDetail} stopLabel={stopLabel}
          callBar={callBar} onOpenZoom={mode === 'live' ? openZoom : undefined} density={density} stageMove={winback ? null : writeBindings.stage} sample={mode === 'fixture'} previewItem={previewItem} previewOwner={previewOwner}
          companyNotice={openNotice} onRetryNotice={retryNotice} />}
    </section>,
    activity: <ActivityLog data={shownData} placeholder={placeholder} ownerNames={ownerNames} sample={mode === 'fixture'} />,
    // 架電結果の入力欄。案件を選んでいるときだけ出す。「記録して次へ」で HubSpot に保存する
    result: selectedId === null ? <div className="dock-scroll"><p className="dock-placeholder">{placeholder}</p></div>
      : winback ? <div className="dock-scroll"><p className="dock-placeholder">{WINBACK_RESULT_NOTE}</p></div>
      : <div className="cq-result-slot" data-testid="result-slot" data-deal-id={selectedId}>
        {!storeReady ? <p role="status" className="cq-loading">架電結果の入力欄を準備しています…</p> : <CallResultForm key={`${mode}:${selectedId}`} dealId={selectedId}
          team={resultTeamOf(meTeams, shownData?.deal.pipeline_id ?? null)} ctx={loadedData !== null ? writeBindings.stage : null}
          current={shownData !== null && shownData.deal.id === selectedId ? (shownData.selected as WorkspaceResponse['selected'] | undefined)?.deal ?? {} : null}
          draft={draft} onChange={changeDraft} today={today} onSaved={onResultSaved} onClear={clearDraft}
          collapsed={formCollapsed} onCollapsedChange={setFormCollapsed} endedCall={endedCall}
          focusCallId={endedCall?.callId != null && endedCall.callId !== handledCall ? endedCall.callId : null} onCallHandled={setHandledCall}
          recordBlocked={recordBlockedNotice !== null} persistFailed={persistFailed}
          autoFocus={focusFormFor === selectedId} onAnnounce={announce}
          notice={recordBlockedNotice ?? (formNotice?.dealId === selectedId ? formNotice.text : undefined)}
          noticeTone={recordBlockedNotice === null && formNotice?.dealId === selectedId ? formNotice.tone : undefined} />}
      </div>,
    links: selectedId === null ? <div className="dock-scroll"><p className="dock-placeholder">{placeholder}</p></div> : <div className="cq-linkpanel">
      <div className="cq-linkpanel-head">
        <CenterTabBar tabs={center} />
        <button type="button" className="cq-maximize" data-testid="links-maximize"
          title={maxLinks ? '元の大きさに戻します(Esc でも戻せます)' : 'このパネルを画面いっぱいに広げます(Esc か「戻す」で戻ります)'}
          onClick={() => { if (!maxLinks) dispatchLayout({ type: 'activate', panel: 'links' }); setMaxLinks(m => !m); }}>{maxLinks ? '戻す' : '広げる'}</button>
      </div>
      <div className="cq-cpanels">
        {/* 固定のタブ。前に出すまで枠は作らない (最初に前に出るのは求人検索だけ) */}
        {center.fixed.map(f => <CenterPanel key={f.def.id} id={f.def.id} active={center.active === f.def.id}>
          <FixedPanelBody item={f} searchMode={searchMode} onSearchMode={setSearchMode} />
        </CenterPanel>)}
        {center.links.map(l => <CenterPanel key={l.id} id={l.id} active={center.active === l.id}>
          <LinkView tab={l} onClose={() => { center.close(l.id); }} />
        </CenterPanel>)}
      </div>
    </div>,
  };

  return <OwnerChoicesProvider value={ownerChoices}><div className="crm-app cq-app"><CrmModeSwitch winback={winback} recall={recall} showWinback={canRank} /><FailedWritesBadge fixture={mode === 'fixture'} />
    {writeBindings.conflict !== null && <ConflictDialog view={writeBindings.conflict} />}
    {/* 画面全体の読み上げ欄 (記録した・記録できない理由)。常に置いておき、中身だけ変える */}
    <p className="cq-sr-only" role="status" data-testid="screen-announcement">{announcement.text}{announcement.n % 2 === 1 ? '\u00a0' : ''}</p>
    {mode === 'fixture' && <div className="cq-fixture-banner" role="status" aria-label="データの種類" data-testid="fixture-banner">
      <strong>架空サンプルを表示中です。表示内容はすべて架空で、HubSpot には接続しません。</strong>
      <button type="button" disabled={inCall} onClick={() => { switchMode('live'); }}
        title={inCall ? undefined : '実際の HubSpot のデータに戻します'}>実データに戻す</button>
    </div>}

    {winback ? <p className="cq-layout-note" data-testid="winback-note">{winbackNote(state.partial?.winback?.days ?? null)}</p>
      : recall ? <div className="cq-layout-note cq-recall-bar" data-testid="recall-note">
        <span className="cq-field"><span className="cq-field-label">担当</span>
          <OwnerFilter owner={filters.owner} effective={effectiveOwner} needsPick={needsOwnerPick}
            onChange={owner => { update({ owner }); }} owners={owners.state} onReload={owners.reload} /></span>
        <p>{recallNote(recallOlder)}{' '}
          {recallOlder ? <a href={recallUrl(false, filters.owner)}>{RECALL_RECENT_DAYS} 日以内に戻す</a>
            : recallSummary?.older != null && recallSummary.older > 0 && <a href={recallUrl(true, filters.owner)} data-testid="recall-older">{RECALL_RECENT_DAYS} 日より前の再架電日（{recallSummary.older.toLocaleString('ja-JP')} 件。かけた分を含む）を見る</a>}</p>
        {/* かけた分は、まだかけていない分を読み終えてから出るので、件数と、その分だけを開く入口を上に出す */}
        <p data-testid="recall-called">{recallCalled
          ? <a href={recallUrl(recallOlder, filters.owner)}>{RECALL_SECTION_LABELS.open}分から見る</a>
          : (recallSummary?.called ?? 0) > 0 && <a href={recallUrl(recallOlder, filters.owner, true)} data-testid="recall-called-link">
            {RECALL_SECTION_LABELS.called}の取引だけを見る（ここまで読んだ分で {(recallSummary?.called ?? 0).toLocaleString('ja-JP')} 件）</a>}</p>
      </div>
      : <QueueToolbar summary={toolbarSummary} keepOpen={panelOpen || sortOpen} onClose={closeToolbar}>
    <form ref={filterBarRef} className="cq-filters" aria-label="絞り込みと並び替え" onSubmit={e => { e.preventDefault(); update({ q: qDraft }); }}>
      <div className="cq-bar cq-fields cq-fields-scope">
        <div className="cq-field"><span className="cq-field-label">パイプライン</span>
        <QueuePipelinePicker pipelines={pipelines.pipelines} selected={selectedPipelineIds(filters)} onApply={ids=>{setFilters(prev=>withPipelines(prev,ids));}} /></div>
        {pipeline && <div className="cq-field"><span className="cq-field-label">ステージ</span>
          <StageFilter key={`${mode}|${selectedPipelineIds(filters).join(',')}|${filters.target ?? ''}`} pipeline={pipeline} selected={filters.stages} pipelines={pipelines.pipelines.filter(p=>selectedPipelineIds(filters).includes(p.id))} all={filters.target==='all'}
            labelsUnavailable={pipelines.labelsUnavailable} onApply={stages => { update({ stages }); }} /></div>}
        <label className={`cq-field cq-target-label${filters.target === 'all' ? ' is-set' : ''}`}>対象<select aria-label="対象" value={filters.target ?? 'calling'} onChange={e=>{setFilters(prev=>withTarget(prev,e.target.value==='all'?'all':undefined));}}><option value="calling">架電対象だけ</option><option value="all">すべての取引</option></select></label>
        <div className="cq-field"><span className="cq-field-label">担当</span>
        <OwnerFilter owner={filters.owner} effective={effectiveOwner} needsPick={needsOwnerPick}
          onChange={owner => { update({ owner }); }} owners={owners.state} onReload={owners.reload} /></div>
      </div>
      <div className="cq-bar cq-fields cq-fields-search">
        <label className="cq-field cq-search-field">会社名・案件名で検索
        <input className={`cq-search${qDraft !== '' ? ' is-set' : ''}`} type="search" aria-label="キーワード(会社名・案件名)" value={qDraft} maxLength={100}
          placeholder="会社名・案件名で検索" onChange={e => { setQDraft(e.target.value); }} />
        </label>
        <label className="cq-field">並び
        <select className={`cq-sort${filters.sort !== 'default' ? ' is-set' : ''}`} aria-label="並び替え" value={filters.sort} onChange={e => { if (e.target.value === 'other') { setSortOpen(true); setPanelOpen(false); } else update({ sort: e.target.value as QueueSort }); }}>
          {sortsFor(filters, canRank).map(s => <option key={s.value} value={s.value}>{s.label}</option>)}
          {parsePropertySort(filters.sort) !== null && <option value={filters.sort}>{catalog.state.phase === 'ready' ? catalog.state.index.deals.get(parsePropertySort(filters.sort)?.property ?? '')?.prop.label ?? '選んだ項目' : '選んだ項目'} {parsePropertySort(filters.sort)?.direction === 'desc' ? '降順' : '昇順'}</option>}<option value="other">ほかの項目で並べ替え…</option></select></label>
        {filters.target !== 'all' && <label className="cq-toggle"><input type="checkbox" checked={filters.due === 'today'}
          onChange={e => { update({ due: (e.target.checked ? 'today' : 'all') }); }} />次回日が来たものだけ</label>}
      </div>
      <div className="cq-bar cq-panel-actions">
        {viewName !== null && <span className="cq-view-name" data-testid="current-view-name" title={`開いている保存済みのビュー: ${viewName}`}>ビュー: {viewName}</span>}
        <button type="button" className={`cq-btn cq-btn-main cq-more-toggle${detailCount > 0 ? ' is-set' : ''}`} aria-expanded={panelOpen} aria-controls="cq-advanced"
          onClick={() => { setPanelOpen(o => !o); }}>詳細条件{detailCount > 0 && <span className="cq-badge">{detailCount}</span>}</button>
        <button type="button" className="cq-btn cq-btn-main" onClick={() => { setPanelOpen(true); setAddFocus(true); }}>条件を追加</button>
        {(hasConditions || qDraft !== '') && <button type="button" className="cq-btn cq-btn-quiet" onClick={clearAll}>条件をクリア</button>}
        <BarMenu mode={mode} inCall={inCall} onResetLayout={() => { dispatchLayout({ type: 'reset' }); }}
          onSwitchMode={() => { switchMode(mode === 'live' ? 'fixture' : 'live'); }} />
      </div>
      {chips.length > 0 && <ul className="cq-chips" aria-label="適用中の条件">
        {chips.map(c => <li key={c.key} className={c.separator ? 'cq-chip-or' : 'cq-chip'}><span title={c.title}>{c.label}</span>
          {!c.separator && <button type="button" aria-label={`「${c.label}」を外す`} onClick={() => { removeChip(c); }}>×</button>}</li>)}
      </ul>}
      {filters.target !== 'all' && parsePropertySort(filters.sort) !== null && <p className="cq-sort-note">{PROPERTY_SORT_NOTE}</p>}
      {filters.target === 'all' && <p className="cq-sort-note">選んだパイプラインのすべてのステージを表示します。件数は条件に合う取引の総数です。架電禁止・ブロックには発信できません。</p>}
      <div id="cq-advanced" role="dialog" aria-label="詳細条件" className="cq-advanced cq-filter-drawer" style={{top: drawerTop}} hidden={!panelOpen}>
        <div className="cq-drawer-heading"><h2>詳細条件</h2><button type="button" className="cq-btn" onClick={() => { setPanelOpen(false); }}>条件のパネルを閉じる</button></div>
        {panelOpen && <QueueGroupEditor catalog={catalog.state} groups={groupsOf(filters)} filters={{...filters, owner: filters.owner || (effectiveOwner ?? (mode === 'live' ? 'me' : ''))}} choices={{ pipelines: pipelines.pipelines, selectedPipelineIds: selectedPipelineIds(filters), allDeals: filters.target === 'all', owners: owners.state }} onReload={catalog.reload} focusAdd={addFocus} onFocusAddDone={addFocusDone}
          onChange={gs => { update(groupPatch(gs)); }} />}

        <div className="cq-ranges">
          <fieldset className="cq-range"><legend>次回架電日</legend>
            <label>から<DatePicker value={filters.nextFrom} onChange={v => { update({ nextFrom: v }); }} /></label>
            <label>まで<DatePicker value={filters.nextTo} onChange={v => { update({ nextTo: v }); }} /></label></fieldset>
          <fieldset className="cq-range"><legend>最終架電日</legend>
            <label>から<DatePicker value={filters.lastFrom} onChange={v => { update({ lastFrom: v }); }} /></label>
            <label>まで<DatePicker value={filters.lastTo} onChange={v => { update({ lastTo: v }); }} /></label></fieldset>
        </div>
        <SavedViews query={currentQuery} search={search} fixture={mode === 'fixture'} onNavigate={navigateView} onActiveName={setViewName} />
      </div>
    </form>
    </QueueToolbar>}
    <TodayMetrics fixture={mode === 'fixture'} settings={{ catalog: catalog.state, onReloadCatalog: catalog.reload, onOpenChange: setMetricsSettingsOpen,
      choices: { pipelines: metricPipelines.pipelines, selectedPipelineIds: metricPipelines.pipelines.map(p => p.id), allDeals: false, owners: owners.state } }} />
    {sortOpen && <QueueSortDialog onClose={() => { setSortOpen(false); }}><PropertySortPicker key={filters.sort} catalog={catalog.state} sort={filters.sort} onChange={sort => { update({ sort }); setSortOpen(false); }} /></QueueSortDialog>}
    {layoutNote && <p className="cq-layout-note" role="status" data-testid="layout-note">{LAYOUT_UPDATED_NOTE}
      <button type="button" onClick={() => { setLayoutNote(false); }}>閉じる</button></p>}

    <LinkOpenerContext.Provider value={selectedId !== null ? openLinkInPanel : null}>
      <Dock layout={layout} dispatch={layoutDispatch} panels={panels} maximized={maxLinks ? 'links' : null} />
    </LinkOpenerContext.Provider>
    {/* Zoom の枠 (右から開く引き出し)。閉じている間も外さず、同じ大きさのまま画面の外へ送る
        (display:none にしない。iframe を作り直すと通話が切れ、発信の依頼も届かなくなる) */}
    <div id="cq-zoom-drawer" ref={drawerRef} className={`cq-zoom-drawer${drawerOpen ? ' is-open' : ''}`} data-testid="zoom-drawer"
      aria-hidden={!drawerOpen} inert={!drawerOpen}
      onKeyDown={e => { if (e.key === 'Escape' && drawerOpen) { e.preventDefault(); closeZoom(); } }}>
      <ZoomPhonePanel zoom={zoom} iframeRef={iframeRef} link={endedCall !== null ? 'selected' : callRecorded ? 'recorded' : 'none'} onClose={closeZoom} />
    </div>
  </div></OwnerChoicesProvider>;
}
