import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { WriteApi } from './crmWrite';
import { buildPatchBody, fieldKey, requestSignature, stageKey } from './writeModel';
import type { SaveRequest } from './writeModel';
import type { EditSchema, PatchPartial, PropValues, WriteObject } from './writeTypes';

/** 1 回の保存の状態 (headless-crm-design §12: 緑 = 保存済み / 黄 = 一時保存・HubSpot 反映待ち / 赤 = 保存できていません) */
export type FieldStatus =
  | { phase: 'saving' }
  | { phase: 'saved' }
  /** 一時保存した。`slow` は 30 分(表示していた時間で数える)たってもまだ反映されていない */
  | { phase: 'queued'; slow: boolean }
  /** 保存できていない。`req` があれば同じ操作 (同じ operation_id) で再試行できる */
  | { phase: 'error'; message: string; req: SaveRequest | null }
  /** 入力の誤り (422)。直して保存し直す */
  | { phase: 'invalid'; message: string };

export type SaveOutcome =
  | { kind: 'saved' | 'queued' | 'conflict' }
  | { kind: 'invalid'; errors: Record<string, string>; missing: string[] }
  | { kind: 'error'; message: string };

/** 保存した値の仮の表示 (読み直した詳細に切り替わるまで。`pending` は HubSpot 反映待ち) */
export interface ValueOverlay { value: string | null; pending: boolean; fetchedAt: string | null }
export interface StageOverlay { pipeline_id: string; stage_id: string; label: string; pending: boolean; fetchedAt: string | null }

/** `object` は HubSpot の現在値が違ったオブジェクト (案件 / 担当者 / 会社)。`current` はそのオブジェクトの項目の現在値 */
export interface ConflictState { req: SaveRequest; object: WriteObject; current: PropValues; changed: string[] }

export type SchemaState =
  | { phase: 'idle' | 'loading' }
  | { phase: 'ready'; schema: EditSchema }
  | { phase: 'error' };

/** 最初の確認までの間隔。以降は倍々(5, 10, 20, 40 秒)で、最大 `POLL_INTERVAL_MS * 12`(60 秒) */
export const POLL_INTERVAL_MS = 5_000;
/** 確認をやめるまで。タブが隠れていた時間は数えない(やめても黄色のまま「まだ反映待ちです」と出す) */
export const POLL_MAX_MS = 30 * 60_000;
/** 確認の間隔の上限は最初の間隔の何倍か(5 秒なら 60 秒) */
const POLL_CAP_FACTOR = 12;

/** `n` 回目(0 始まり)の確認までの待ち。5, 10, 20, 40, 60, 60, ... 秒(`firstMs` = 5 秒のとき) */
export function pollDelayMs(n: number, firstMs: number = POLL_INTERVAL_MS): number {
  return Math.min(firstMs * 2 ** Math.min(n, 30), firstMs * POLL_CAP_FACTOR);
}

export const WRITES_OFF_NOTE = 'この案件はまだ編集できません（試験運用中）';

export interface UseCrmWriteOptions {
  dealId: string | null;
  api: WriteApi;
  /** 保存が済んだ (HubSpot に反映された) とき。詳細を読み直す */
  onSaved: (dealId: string) => void;
  /** 保存が成功した (緑 = saved、黄 = queued) とき。保存した内容で、一覧の条件から外れたかを判定する */
  onWritten?: ((req: SaveRequest, kind: 'saved' | 'queued') => void) | undefined;
  /** 反映待ちが後で HubSpot に入った・一部だけ入ったとき。`req` は入った分だけ */
  onReflected?: ((req: SaveRequest) => void) | undefined;
  pollIntervalMs?: number | undefined;
  newId?: (() => string) | undefined;
}

/** サーバーのエラーのキーは、案件の項目は項目名、担当者・会社は `contact.x` / `company.x`、全体は `_`。項目に出す文言を選ぶ */
export function errorKey(object: WriteObject, name: string): string {
  return object === 'deal' ? name : `${object}.${name}`;
}

/** `allowAny` = この要求のどの項目にも固有のエラーが無いとき、残りのエラー (項目名の無いもの) を代わりに見せる */
export function invalidMessage(errs: Readonly<Record<string, string>>, object: WriteObject, name: string, allowAny: boolean): string {
  const general = errs[object === 'deal' ? '_' : `${object}._`] ?? errs._;
  const any = allowAny ? Object.values(errs)[0] : undefined;
  return errs[errorKey(object, name)] ?? general ?? any ?? '保存できませんでした。入力を確かめてください。';
}

/** 途中まで書けた分だけの要求 (どのオブジェクトが保存されたかは、応答に値があるかで見分ける) */
export function partialRequest(req: SaveRequest, partial: PatchPartial): SaveRequest {
  const dealSaved = Object.keys(partial.values).length > 0;
  return {
    ...req,
    changes: req.changes.filter(c => (c.object === 'deal' ? dealSaved : c.object in partial.objects_values)),
    ...(req.stage && 'dealstage' in partial.values ? {} : { stage: undefined }),
  };
}

export function useCrmWrite({ dealId, api, onSaved, onWritten, onReflected, pollIntervalMs = POLL_INTERVAL_MS, newId }: UseCrmWriteOptions) {
  const [schemaState, setSchemaState] = useState<{ dealId: string | null; s: SchemaState }>({ dealId: null, s: { phase: 'idle' } });
  const [statuses, setStatuses] = useState<Readonly<Record<string, FieldStatus>>>({});
  const [overlay, setOverlay] = useState<Readonly<Record<string, ValueOverlay>>>({});
  const [stageOverlay, setStageOverlay] = useState<Readonly<Record<string, StageOverlay>>>({});
  const [disabled, setDisabled] = useState<ReadonlySet<string>>(() => new Set());
  const [conflict, setConflict] = useState<ConflictState | null>(null);
  const opIds = useRef(new Map<string, string>());
  const timers = useRef(new Set<ReturnType<typeof setTimeout>>());
  /** タブが隠れて止めている確認を、表示に戻ったときに再開する登録(外すための関数) */
  const parked = useRef(new Set<() => void>());
  const alive = useRef(true);
  const isAlive = () => alive.current;
  const onSavedRef = useRef(onSaved);
  const onWrittenRef = useRef(onWritten);
  const onReflectedRef = useRef(onReflected);
  const apiRef = useRef(api);
  useEffect(() => { onSavedRef.current = onSaved; onWrittenRef.current = onWritten; onReflectedRef.current = onReflected; apiRef.current = api; });
  useEffect(() => {
    alive.current = true;
    const t = timers.current;
    const p = parked.current;
    return () => { alive.current = false; t.forEach(x => { clearTimeout(x); }); t.clear(); p.forEach(off => { off(); }); p.clear(); };
  }, []);

  // 編集できる項目の一覧 (案件を選んだら読む。読めなければ編集の入口を出さない)
  useEffect(() => {
    if (dealId === null) return;
    const ctl = new AbortController();
    void api.editSchema(dealId, ctl.signal).then(r => {
      if (ctl.signal.aborted) return;
      setSchemaState({ dealId, s: r.ok ? { phase: 'ready', schema: r.data } : { phase: 'error' } });
    });
    return () => { ctl.abort(); };
  }, [dealId, api]);
  const schema = useMemo<SchemaState>(() => (dealId === null ? { phase: 'idle' } : schemaState.dealId === dealId ? schemaState.s : { phase: 'loading' }), [dealId, schemaState]);
  const writesEnabled: boolean | null = schema.phase === 'ready' ? schema.schema.writes_enabled && !(dealId !== null && disabled.has(dealId)) : null;

  const setStatus = useCallback((keys: readonly string[], st: FieldStatus | null) => {
    setStatuses(prev => {
      const kept = Object.entries(prev).filter(([k]) => !keys.includes(k));
      return Object.fromEntries(st === null ? kept : [...kept, ...keys.map(k => [k, st] as const)]);
    });
  }, []);

  const keysOf = (req: SaveRequest): string[] => [
    ...req.changes.map(c => fieldKey(req.dealId, c.object, c.name)),
    ...(req.stage ? [stageKey(req.dealId)] : []),
  ];

  const setOverlays = useCallback((req: SaveRequest, saved: { values: PropValues; objects_values: Record<string, PropValues> } | null, pending: boolean) => {
    setOverlay(prev => {
      const next = { ...prev };
      for (const c of req.changes) {
        // 案件の項目は values、担当者・会社の項目は objects_values[contact|company] に保存後の値が入る
        const values = saved === null ? null : c.object === 'deal' ? saved.values : (saved.objects_values[c.object] ?? null);
        const v = values !== null && c.name in values ? values[c.name] ?? null : c.value;
        next[fieldKey(req.dealId, c.object, c.name)] = { value: v, pending, fetchedAt: req.fetchedAt ?? null };
      }
      return next;
    });
    if (req.stage) {
      const st = req.stage;
      setStageOverlay(prev => ({ ...prev, [req.dealId]: { pipeline_id: st.pipeline_id, stage_id: st.stage_id, label: st.label, pending, fetchedAt: req.fetchedAt ?? null } }));
    }
  }, []);

  const clearPending = useCallback((req: SaveRequest) => {
    const gone = new Set(req.changes.map(c => fieldKey(req.dealId, c.object, c.name)));
    setOverlay(prev => Object.fromEntries(Object.entries(prev).filter(([k]) => !gone.has(k))));
    if (req.stage) setStageOverlay(prev => Object.fromEntries(Object.entries(prev).filter(([k]) => k !== req.dealId)));
  }, []);

  const poll = useCallback((opId: string, req: SaveRequest) => {
    // 状態の確認は台帳を読むことがあるので、間隔を倍々に延ばし、隠れたタブでは止める
    // (負荷試験: 一定の 10 秒間隔だと、台帳が詰まるほど確認が増えて Turso の読み取りが膨らんだ)。
    // 上限の時間は、最初の間隔に比例させる(テストで間隔を縮めても同じ形になる)
    const budgetMs = POLL_MAX_MS * (pollIntervalMs / POLL_INTERVAL_MS);
    let n = 0;
    let waitedMs = 0;
    const schedule = () => {
      const delay = pollDelayMs(n, pollIntervalMs);
      const t = setTimeout(() => { timers.current.delete(t); void tick(delay); }, delay);
      timers.current.add(t);
    };
    const tick = async (delay: number) => {
      if (!isAlive()) return;
      if (typeof document !== 'undefined' && document.visibilityState === 'hidden') {
        // 隠れている間は確認しない(時間も数えない)。表示に戻ったらすぐ確認する
        const resume = () => {
          if (document.visibilityState === 'hidden') return;
          off();
          void tick(0);
        };
        const off = () => { document.removeEventListener('visibilitychange', resume); parked.current.delete(off); };
        document.addEventListener('visibilitychange', resume);
        parked.current.add(off);
        return;
      }
      waitedMs += delay;
      n += 1;
      const r = await apiRef.current.operation(opId);
      if (!isAlive()) return;
      if (r.ok && r.data.status === 'saved') {
        setStatus(keysOf(req), { phase: 'saved' });
        setOverlays(req, null, false);
        onSavedRef.current(req.dealId);
        onReflectedRef.current?.(req);
        return;
      }
      if (r.ok && r.data.status === 'failed') {
        setStatus(keysOf(req), { phase: 'error', message: 'HubSpot に反映できませんでした。管理者に確認を依頼してください。', req: null });
        clearPending(req);
        return;
      }
      if (waitedMs >= budgetMs) { setStatus(keysOf(req), { phase: 'queued', slow: true }); return; }
      schedule();
    };
    schedule();
  }, [pollIntervalMs, setStatus, setOverlays, clearPending]);

  const save = useCallback(async (req: SaveRequest): Promise<SaveOutcome> => {
    const sig = requestSignature(req);
    let opId = opIds.current.get(sig);
    if (opId === undefined) { opId = (newId ?? (() => crypto.randomUUID()))(); opIds.current.set(sig, opId); }
    let keys = keysOf(req);
    setStatus(keys, { phase: 'saving' });
    const out = await apiRef.current.patchDeal(req.dealId, buildPatchBody(req, opId));
    if (!isAlive()) return { kind: 'error', message: '' };
    // 複数オブジェクトの保存が途中で止まった: 先に書けた分は保存済みとして表示し、詳細を読み直す。
    // 残りの項目だけを失敗として扱う (「何も保存されていない」と誤らない)
    const partial: PatchPartial | undefined = out.kind === 'invalid' ? out.body.partial ?? undefined : out.kind === 'forbidden' || out.kind === 'error' ? out.partial : undefined;
    let savedKeys: readonly string[] = [];
    if (partial !== undefined) {
      const part = partialRequest(req, partial);
      savedKeys = keysOf(part);
      if (savedKeys.length > 0) {
        setOverlays(part, { values: partial.values, objects_values: partial.objects_values }, false);
        setStatus(savedKeys, { phase: 'saved' });
        keys = keys.filter(k => !savedKeys.includes(k));
        onReflectedRef.current?.(part);
      }
      onSavedRef.current(req.dealId);
    }
    switch (out.kind) {
      case 'saved':
        opIds.current.delete(sig);
        setOverlays(req, { values: out.response.values, objects_values: out.response.objects_values }, false);
        setStatus(keys, { phase: 'saved' });
        onSavedRef.current(req.dealId);
        onWrittenRef.current?.(req, 'saved');
        return { kind: 'saved' };
      case 'queued':
        opIds.current.delete(sig);
        setOverlays(req, null, true);
        setStatus(keys, { phase: 'queued', slow: false });
        poll(out.response.operation_id, req);
        onWrittenRef.current?.(req, 'queued');
        return { kind: 'queued' };
      case 'conflict':
        opIds.current.delete(sig);
        setStatus(keys, null);
        setConflict({ req, object: out.body.object, current: out.body.current, changed: out.body.changed_by_hubspot });
        return { kind: 'conflict' };
      case 'invalid': {
        opIds.current.delete(sig);
        const errs = out.body.errors;
        const allowAny = !req.changes.some(c => errs[errorKey(c.object, c.name)] !== undefined);
        for (const c of req.changes) {
          const k = fieldKey(req.dealId, c.object, c.name);
          if (savedKeys.includes(k)) continue;
          setStatus([k], { phase: 'invalid', message: invalidMessage(errs, c.object, c.name, allowAny) });
        }
        if (req.stage && !savedKeys.includes(stageKey(req.dealId))) setStatus([stageKey(req.dealId)], { phase: 'invalid', message: errs.stage ?? '移すには必要な項目が足りません。' });
        return { kind: 'invalid', errors: errs, missing: out.body.missing_required };
      }
      case 'writes_disabled':
        opIds.current.delete(sig);
        setDisabled(prev => new Set(prev).add(req.dealId));
        setStatus(keys, null);
        return { kind: 'error', message: WRITES_OFF_NOTE };
      case 'forbidden':
        opIds.current.delete(sig);
        setStatus(keys, { phase: 'error', message: out.message ?? (savedKeys.length > 0 ? '一部は保存しました。残りはこの操作をする権限がありません。' : 'この操作をする権限がありません。'), req: null });
        return { kind: 'error', message: out.message ?? 'この操作をする権限がありません。' };
      case 'queue_full': {
        // 受け付けなかったので何も保存されていない。再試行は新しい操作 (operation_id) にする。
        // 同じ鍵を残すと、混雑が解けても保存済みの失敗の結果が返り続ける
        opIds.current.delete(sig);
        const message = 'いま保存を受け付けられません。何も保存されていません。少し待ってからもう一度お試しください。';
        setStatus(keys, { phase: 'error', message, req });
        return { kind: 'error', message };
      }
      case 'rate_limited': {
        // 受け付けなかったので何も保存されていない。キューには積まない。再試行は新しい操作 (operation_id) にする
        opIds.current.delete(sig);
        const message = '短時間に保存が多すぎます。少し待ってから保存してください。何も保存されていません。';
        setStatus(keys, { phase: 'error', message, req });
        return { kind: 'error', message };
      }
      case 'discarded': {
        opIds.current.delete(sig);
        const message = '管理者がこの保存を取り消しました。内容を確かめて、もう一度保存してください。';
        setStatus(keys, { phase: 'error', message, req });
        return { kind: 'error', message };
      }
      case 'error': {
        // HubSpot に届いたか分からない。同じ operation_id で再送できるよう鍵は残す
        // 途中まで書けていた (partial) ときは、書けた分は保存済みと分かっている
        const message = savedKeys.length > 0
          ? `${out.message}一部は保存しました。残りをもう一度保存してください。`
          : `${out.message}保存できたか確認できません。もう一度保存してください。`;
        setStatus(keys, { phase: 'error', message, req });
        return { kind: 'error', message };
      }
    }
  }, [newId, poll, setOverlays, setStatus]);

  const resolveConflict = useCallback((choice: 'theirs' | 'mine') => {
    const c = conflict;
    if (c === null) return;
    setConflict(null);
    if (choice === 'theirs') {
      setOverlay(prev => {
        const next = { ...prev };
        for (const ch of c.req.changes) if (ch.object === c.object && ch.name in c.current) next[fieldKey(c.req.dealId, ch.object, ch.name)] = { value: c.current[ch.name] ?? null, pending: false, fetchedAt: c.req.fetchedAt ?? null };
        return next;
      });
      onSavedRef.current(c.req.dealId);
      return;
    }
    // 自分の値で上書き: HubSpot の今の値を「見た値」として送り直す (新しい操作なので operation_id も新しくなる)
    void save({ ...c.req, changes: c.req.changes.map(ch => (ch.object === c.object && ch.name in c.current ? { ...ch, base: c.current[ch.name] ?? null } : ch)) });
  }, [conflict, save]);

  const dismiss = useCallback((key: string) => { setStatus([key], null); }, [setStatus]);

  return useMemo(() => ({
    schema, writesEnabled, statuses, overlay, stageOverlay, conflict, save, resolveConflict, dismiss,
  }), [schema, writesEnabled, statuses, overlay, stageOverlay, conflict, save, resolveConflict, dismiss]);
}

export type CrmWrite = ReturnType<typeof useCrmWrite>;
export type { WriteObject };
