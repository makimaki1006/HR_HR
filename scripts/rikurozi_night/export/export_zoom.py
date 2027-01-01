"""Zoom Phone の写しを取る（毎朝用。data-request.md 4 章の形）。読むだけ。

使い方: python3 -I export_zoom.py <出力> <状態> <since> <until>
Mac の毎朝の処理と、読む対象・ファイルの形は同じ。
ログには件数だけを出す（ID・名前・メール・部署名は出さない）。
"""
import csv
import datetime
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from apis import Zoom  # noqa: E402

OUT, WORK, SINCE_S, UNTIL_S = sys.argv[1:5]
SINCE = datetime.date.fromisoformat(SINCE_S)
UNTIL = datetime.date.fromisoformat(UNTIL_S)
# 対象の部署（名前はリポジトリに書かない）
DEPTS = {d.strip() for d in os.environ['RIKUROZI_NIGHT_ZOOM_DEPTS'].split(',') if d.strip()}
if not DEPTS:
    raise SystemExit('RIKUROZI_NIGHT_ZOOM_DEPTS が空です')
z = Zoom()
os.makedirs(WORK, exist_ok=True)
os.makedirs(OUT, exist_ok=True)
os.chmod(OUT, 0o700)


def log(*a):
    print('zoom', *a, flush=True)


def wjson(name, obj):
    t = os.path.join(OUT, name + '.tmp')
    with open(t, 'w', encoding='utf-8') as f:
        json.dump(obj, f, ensure_ascii=False)
    os.replace(t, os.path.join(OUT, name))


def tail9(s):
    if s is None:
        return None
    d = re.sub(r'\D', '', str(s))
    return d[-9:] if len(d) >= 9 else None


def utc_s(s):
    if not s:
        return None
    try:
        t = datetime.datetime.fromisoformat(str(s).replace('Z', '+00:00'))
    except ValueError:
        return None
    if t.tzinfo is None:
        return None
    return t.astimezone(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')


# ユーザー（毎回その時点の全員から対象の部署だけ）
users = []
tok = ''
while True:
    p = {'page_size': 100}
    if tok:
        p['next_page_token'] = tok
    v = z.get('/phone/users', p)
    users += v.get('users', [])
    tok = v.get('next_page_token') or ''
    if not tok:
        break
dept = {u['id']: u.get('department') for u in users}
inc = {uid for uid, d in dept.items() if d in DEPTS}
tmp = os.path.join(OUT, 'zoom_phone_users.csv.tmp')
with open(tmp, 'w', encoding='utf-8', newline='') as f:
    w = csv.writer(f)
    w.writerow(['user_id', 'email', 'department'])
    for u in users:
        if u['id'] in inc:
            w.writerow([u['id'], u.get('email') or '', u.get('department')])
os.replace(tmp, os.path.join(OUT, 'zoom_phone_users.csv'))
log('users', len(users), 'included', len(inc))

st_path = os.path.join(WORK, 'zoom-stats.json')
S = json.load(open(st_path)) if os.path.exists(st_path) else {'done': [], 'calls': 0, 'bad_start': 0, 'bad_id': 0}
d = SINCE
while d <= UNTIL:
    ds = d.isoformat()
    if ds not in S['done']:
        start = datetime.datetime(d.year, d.month, d.day, tzinfo=datetime.timezone.utc) - datetime.timedelta(hours=9)
        end = start + datetime.timedelta(days=1) - datetime.timedelta(seconds=1)
        f = start.strftime('%Y-%m-%dT%H:%M:%SZ')
        t = end.strftime('%Y-%m-%dT%H:%M:%SZ')
        n = 0
        tok = ''
        kept = 0
        bad = {'bad_start': 0, 'bad_id': 0}
        for fn in os.listdir(OUT):
            if fn.startswith(f'call-logs-{ds}-'):
                os.remove(os.path.join(OUT, fn))
        while True:
            p = {'from': f, 'to': t, 'page_size': 300}
            if tok:
                p['next_page_token'] = tok
            v = z.get('/phone/call_logs', p)
            rows = []
            for lg in v.get('call_logs', []) or []:
                if lg.get('direction') != 'outbound':
                    continue
                uid = lg.get('user_id')
                if uid and uid in dept and uid not in inc:
                    continue
                st = utc_s(lg.get('start_time')) if lg.get('start_time') else utc_s(lg.get('date_time'))
                if st is None:
                    bad['bad_start'] += 1
                i = lg.get('id') or lg.get('call_id')
                if not i:
                    bad['bad_id'] += 1
                rows.append({'id': i, 'user_id': uid, 'direction': lg.get('direction'), 'start_time': st,
                             'duration': lg.get('duration'), 'result': lg.get('result'),
                             'callee_number': tail9(lg.get('callee_number'))})
            n += 1
            wjson(f'call-logs-{ds}-{n:04d}.json', {'call_logs': rows})
            kept += len(rows)
            tok = v.get('next_page_token') or ''
            if not tok:
                break
        S['calls'] += kept
        for k, val in bad.items():
            S[k] += val
        S['done'].append(ds)
        with open(st_path + '.tmp', 'w') as fh:
            json.dump(S, fh)
        os.replace(st_path + '.tmp', st_path)
        log('day', ds, 'pages', n, 'calls', kept)
    d += datetime.timedelta(days=1)

tot = 0
for fn in sorted(os.listdir(OUT)):
    if fn.startswith('call-logs-'):
        tot += len(json.load(open(os.path.join(OUT, fn)))['call_logs'])
if tot != S['calls']:
    raise SystemExit(f'件数が合いません（ファイル {tot}・数えた {S["calls"]}）')
days = (UNTIL - SINCE).days + 1
wjson('manifest.json', {'format': 1, 'since': SINCE_S, 'until': UNTIL_S,
                        'fetched_at': datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ'),
                        'departments_filtered': True, 'counts': {'days': days, 'calls': tot}})
log('done days', days, 'calls', tot, 'bad_start', S['bad_start'], 'bad_id', S['bad_id'], 'api', z.calls)
