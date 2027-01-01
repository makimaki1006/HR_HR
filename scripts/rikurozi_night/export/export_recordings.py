"""RL40: Zoom の録画（一覧）と参加者を書き出す。読むだけ。
書き出しの形は HR_HR の docs/rikurozi_ops/data-request.md 7 章。録画のファイル・URL・文字起こしは読まない・書かない。
使い方: python3 -I export_recordings.py OUT WORK SINCE UNTIL
対象のユーザー = Zoom のユーザーのうち、メールが HubSpot の担当者（有効・無効）にある人。
"""
import sys, os, json, re, datetime, urllib.parse, concurrent.futures
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from apis import ApiError, HubSpot, Zoom
req = HubSpot().req
zoom = Zoom(gap=0.25)
OUT, WORK, SINCE, UNTIL = sys.argv[1:5]
os.makedirs(OUT, exist_ok=True); os.chmod(OUT, 0o700); os.makedirs(WORK, exist_ok=True); os.chmod(WORK, 0o700)
# 社内の参加者の見分け方は #577（src/deal_note/zoom.rs の is_internal）と同じ
INTERNAL_DOMAINS = tuple(d.strip().lower() for d in os.environ['RIKUROZI_NIGHT_INTERNAL_DOMAINS'].split(',') if d.strip())
JST = datetime.timezone(datetime.timedelta(hours=9))
def log(*a): print(datetime.datetime.now().strftime('%H:%M:%S'), *a, flush=True)
def wjson(name, obj):
    tmp = os.path.join(OUT, name+'.tmp')
    with open(tmp, 'w', encoding='utf-8') as f: json.dump(obj, f, ensure_ascii=False)
    os.replace(tmp, os.path.join(OUT, name))
class Stop(Exception): pass
def zget(path, params):
    """HTTP の失敗は (コード, Zoom のコード) を返す。401・403 は止める（権限が足りない）。本文は出さない。"""
    try:
        return zoom.get(path, params), None
    except ApiError as e:
        c = (e.http, e.zoom_code)
        if c[0] in ('401', '403'):
            raise Stop(f'HTTP {c[0]} code {c[1]} at {path.split("/")[1]}')
        return None, c
def utc_s(s):
    if not s: return None
    try: t = datetime.datetime.fromisoformat(str(s).replace('Z', '+00:00'))
    except ValueError: return None
    return t.astimezone(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ') if t.tzinfo else None
def enc_uuid(u):
    once = urllib.parse.quote(u, safe='')
    return urllib.parse.quote(once, safe='') if (u.startswith('/') or '//' in u) else once
S = {'users_all':0,'users_target':0,'recordings':0,'out_of_period':0,'participants_fetched':0,'participants_not_fetched':0,'participants_err':{}, 'list_err':0}
st_path = os.path.join(WORK, 'state-rec.json')
st = json.load(open(st_path)) if os.path.exists(st_path) else {'done': [], 'n': 0, 'seen': []}
seen = set(st['seen'])
if os.path.exists(os.path.join(WORK, 'stats-rec.json')) and st['done']: S.update(json.load(open(os.path.join(WORK, 'stats-rec.json'))))
try:
    # HubSpot の担当者のメール → owner ID（メモリだけ。書き出さない）
    owners = {}
    for arch in ('false', 'true'):
        after = None
        while True:
            v = req('GET', f'/crm/v3/owners?limit=500&archived={arch}' + (f'&after={after}' if after else ''))
            for o in v.get('results', []):
                if o.get('email'): owners.setdefault(o['email'].strip().lower(), str(o['id']))
            after = ((v.get('paging') or {}).get('next') or {}).get('after')
            if not after: break
    users = []
    for status in ('active', 'inactive'):
        tok = ''
        while True:
            p = {'page_size': 300, 'status': status}
            if tok: p['next_page_token'] = tok
            v, e = zget('/users', p)
            if e: raise Stop(f'users {e}')
            users += v.get('users', []); tok = v.get('next_page_token') or ''
            if not tok: break
    S['users_all'] = len(users)
    targets = [(u['id'], owners[(u.get('email') or '').strip().lower()]) for u in users if (u.get('email') or '').strip().lower() in owners]
    S['users_target'] = len(targets)
    log('users', len(users), 'targets', len(targets))
    # 期間（日本時間）を 1 か月以内ずつに分ける。Zoom の from/to は日付。前後 1 日広げ、開始時刻で絞る。
    d0 = datetime.date.fromisoformat(SINCE); d1 = datetime.date.fromisoformat(UNTIL)
    lo = datetime.datetime(d0.year, d0.month, d0.day, tzinfo=JST); hi = datetime.datetime(d1.year, d1.month, d1.day, tzinfo=JST) + datetime.timedelta(days=1)
    chunks = []; c = d0 - datetime.timedelta(days=1)
    while c <= d1 + datetime.timedelta(days=1):
        e = min(c + datetime.timedelta(days=27), d1 + datetime.timedelta(days=1)); chunks.append((c.isoformat(), e.isoformat())); c = e + datetime.timedelta(days=1)
    def fetch_parts(u):
        pv, perr = zget(f'/past_meetings/{enc_uuid(u)}/participants', {'page_size': 300})
        ps = []; ok = perr is None
        tok2 = (pv or {}).get('next_page_token') or ''
        while ok:
            for x in (pv.get('participants') or []):
                name = (x.get('name') or '').strip(); em = (x.get('user_email') or '').strip().lower()
                internal = bool(em) and any(em.endswith('@' + d) for d in INTERNAL_DOMAINS)
                key = (name, em)
                if key not in [k for k, _ in ps]: ps.append((key, internal))
            if not tok2: break
            pv, perr = zget(f'/past_meetings/{enc_uuid(u)}/participants', {'page_size': 300, 'next_page_token': tok2})
            if perr: ok = False; break
            tok2 = pv.get('next_page_token') or ''
        return ok, perr, ps
    pool = concurrent.futures.ThreadPoolExecutor(4)
    for uid, owner in targets:
        if uid in st['done']: continue
        found = []
        for f, t in chunks:
            tok = ''
            while True:
                p = {'from': f, 'to': t, 'page_size': 300}
                if tok: p['next_page_token'] = tok
                v, err = zget(f'/users/{uid}/recordings', p)
                if err: S['list_err'] += 1; break
                for m in v.get('meetings', []) or []:
                    u = m.get('uuid'); st_ = utc_s(m.get('start_time'))
                    if not u or u in seen: continue
                    if st_ is None: continue
                    t_ = datetime.datetime.fromisoformat(st_.replace('Z', '+00:00'))
                    if not (lo <= t_ < hi): S['out_of_period'] += 1; continue
                    seen.add(u); found.append((m, st_))
                tok = v.get('next_page_token') or ''
                if not tok: break
        rows = []
        for (m, st_), (ok, perr, ps) in zip(found, pool.map(lambda x: fetch_parts(x[0]['uuid']), found)):
            if not ok:
                k = f'{perr[0]}/{perr[1]}'; S['participants_err'][k] = S['participants_err'].get(k, 0) + 1
                S['participants_not_fetched'] += 1
            else:
                S['participants_fetched'] += 1
            mid = str(m.get('id') or '')
            rows.append({'uuid': m['uuid'], 'meeting_id': mid, 'host_id': m.get('host_id') or uid, 'host_hubspot_owner_id': owner,
                         'topic': m.get('topic') or None, 'start_time': st_, 'duration': m.get('duration'),
                         'participants_status': 'fetched' if ok else 'not_fetched',
                         'participants': [{'name': k[0] or None, 'internal': i} for k, i in ps] if ok else []})
        # 会議 ID の形（数字 9〜12 桁）でないもの（ウェビナー等の特殊な形）は書かない
        rows = [r for r in rows if re.fullmatch(r'\d{9,12}', r['meeting_id'])]
        if rows:
            st['n'] += 1; wjson(f"recordings-{st['n']:04d}.json", {'recordings': rows}); S['recordings'] += len(rows)
        st['done'].append(uid); st['seen'] = sorted(seen)
        json.dump(st, open(st_path + '.tmp', 'w')); os.replace(st_path + '.tmp', st_path)
        json.dump(S, open(os.path.join(WORK, 'stats-rec.json'), 'w'))
        if len(st['done']) % 20 == 0: log('users done', len(st['done']), '/', len(targets), 'recordings', S['recordings'], 'zoom_calls', zoom.calls)
except Stop as e:
    log('STOP', e); json.dump(S, open(os.path.join(WORK, 'stats-rec.json'), 'w')); sys.exit(3)
nr = 0; npart = 0
for f in sorted(os.listdir(OUT)):
    if f.startswith('recordings-') and f.endswith('.json'):
        for r in json.load(open(os.path.join(OUT, f)))['recordings']: nr += 1; npart += len(r['participants'])
wjson('manifest.json', {'format': 1, 'kind': 'zoom_meetings', 'since': SINCE, 'until': UNTIL,
    'fetched_at': datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ'), 'counts': {'recordings': nr, 'participants': npart}})
json.dump(S, open(os.path.join(WORK, 'stats-rec.json'), 'w'))
log('MANIFEST recordings', nr, 'participants', npart, 'stats', {k: v for k, v in S.items()}, 'zoom_calls', zoom.calls)
