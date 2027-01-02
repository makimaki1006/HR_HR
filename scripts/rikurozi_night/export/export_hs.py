"""HubSpot の写しを取る（毎朝用。data-request.md 3 章の形）。読むだけ。

使い方: python3 -I export_hs.py <出力> <状態> <since> <until> [--deal-ids <ファイル>]
  --deal-ids: 通話と更新日の検索をせず、ファイルの取引 ID（1 行 1 つ）だけを読む（項目を足したときの取り直し用）。
  since・until は日本時間の日付 YYYY-MM-DD（両端を含む）。
Mac の毎朝の処理と、読む対象・項目・ファイルの形は同じ。
ログには件数だけを出す（ID・名前・メールは出さない）。
"""
import csv
import datetime
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from apis import HubSpot  # noqa: E402

OUT, WORK, SINCE, UNTIL = sys.argv[1:5]
DEAL_IDS = sys.argv[sys.argv.index('--deal-ids') + 1] if '--deal-ids' in sys.argv else None
JST = datetime.timezone(datetime.timedelta(hours=9))


def jst_ms(day):
    d = datetime.date.fromisoformat(day)
    return str(int(datetime.datetime(d.year, d.month, d.day, tzinfo=JST).timestamp() * 1000))


S = jst_ms(SINCE)
U = jst_ms((datetime.date.fromisoformat(UNTIL) + datetime.timedelta(days=1)).isoformat())
P = ['default', '753186575', '21724969', '62583420', '913508269', '21596025', '22417753']
DP = ['pipeline', 'dealstage', 'createdate', 'hs_lastmodifieddate', 'hubspot_owner_id', 'contract_type',
      'number_of_sales', 'shoudanzokusei', 'hs_object_source', 'hs_object_source_detail_1', 'aposyutokubi',
      'bpo_appo_date', 'contract_start_date', 'scheduled_business_meeting_date', 'talk_apo_rank', 'apo_ai_grade',
      'oubo', 'mensetu', 'naite', 'syoudaku', 'contract_expiration_date',
      'teian']  # teian は RL44（変換で記入の有無だけにする）
DH = ['dealstage', 'pipeline', 'hubspot_owner_id', 'consultant', 'aposyutokusya', 'bpo_26', 'bpo_56', 'bpo_51',
      'nitteigiri', 'shoudanzokusei', 'aposyutokubi', 'bpo_appo_date', 'oubo', 'mensetu', 'naite', 'syoudaku']
CP = ['hs_timestamp', 'hs_call_direction', 'hubspot_owner_id', 'hs_call_duration', 'hs_call_to_number',
      'hs_lastmodifieddate']
hs = HubSpot()
os.makedirs(WORK, exist_ok=True)
os.makedirs(OUT, exist_ok=True)
os.chmod(OUT, 0o700)


def log(*a):
    print('hubspot', *a, flush=True)


def wjson(name, obj):
    tmp = os.path.join(OUT, name + '.tmp')
    with open(tmp, 'w', encoding='utf-8') as f:
        json.dump(obj, f, ensure_ascii=False)
    os.replace(tmp, os.path.join(OUT, name))


def tail9(s):
    if s is None:
        return None
    d = re.sub(r'\D', '', str(s))
    return d[-9:] if len(d) >= 9 else None


def state(name, val=None):
    p = os.path.join(WORK, 'state-' + name + '.json')
    if val is None:
        return json.load(open(p)) if os.path.exists(p) else None
    with open(p + '.tmp', 'w') as f:
        json.dump(val, f)
    os.replace(p + '.tmp', p)


# 1. 定義（パイプライン・ステージ・担当者。毎回その時点の全員）
if not os.path.exists(os.path.join(OUT, 'hubspot_owners.csv')):
    pl = hs.req('GET', '/crm/v3/pipelines/deals')
    wjson('pipelines.json', pl)
    with open(os.path.join(OUT, 'hubspot_stages.csv'), 'w', encoding='utf-8', newline='') as f:
        w = csv.writer(f)
        w.writerow(['pipeline', 'stage', 'label'])
        for p in pl['results']:
            for s in p['stages']:
                w.writerow([p['id'], s['id'], s['label']])
    rows = []
    for arch in ('false', 'true'):
        after = None
        while True:
            q = f'/crm/v3/owners?limit=500&archived={arch}' + (f'&after={after}' if after else '')
            v = hs.req('GET', q)
            for o in v.get('results', []):
                rows.append([o['id'], (o.get('email') or ''), arch])
            after = (v.get('paging') or {}).get('next', {}).get('after')
            if not after:
                break
    tmp = os.path.join(OUT, 'hubspot_owners.csv.tmp')
    with open(tmp, 'w', encoding='utf-8', newline='') as f:
        w = csv.writer(f)
        w.writerow(['owner_id', 'email', 'archived'])
        w.writerows(rows)
    os.replace(tmp, os.path.join(OUT, 'hubspot_owners.csv'))
    log('owners', len(rows))


def keyset(obj, filters, props, prefix, on_page):
    st = state(prefix) or {'last': '0', 'n': 0}
    while True:
        body = {'filterGroups': [{'filters': filters + [
            {'propertyName': 'hs_object_id', 'operator': 'GT', 'value': st['last']}]}],
            'sorts': [{'propertyName': 'hs_object_id', 'direction': 'ASCENDING'}], 'limit': 200,
            'properties': props}
        v = hs.req('POST', f'/crm/v3/objects/{obj}/search', body, 'search')
        res = v.get('results', [])
        if not res:
            break
        on_page(st['n'] + 1, v)
        st['last'] = res[-1]['id']
        st['n'] += 1
        state(prefix, st)
    return st['n']


# 2. 通話（期間の中・OUTBOUND）
if DEAL_IDS:
    state('calls_done', True)
    for k in ('assoc_calls_deals', 'assoc_calls_contacts', 'assoc_contacts_deals', 'dealsearch'):
        state(k + '_done', True)
if not state('calls_done'):
    def callpage(n, v):
        for r in v['results']:
            pr = r.get('properties') or {}
            if 'hs_call_to_number' in pr:
                pr['hs_call_to_number'] = tail9(pr['hs_call_to_number'])
        wjson(f'calls-search-{n:04d}.json', v)
    keyset('calls', [{'propertyName': 'hs_timestamp', 'operator': 'GTE', 'value': S},
                     {'propertyName': 'hs_timestamp', 'operator': 'LT', 'value': U},
                     {'propertyName': 'hs_call_direction', 'operator': 'EQ', 'value': 'OUTBOUND'}],
           CP, 'calls', callpage)
    state('calls_done', True)


def ids_from(prefix):
    out = []
    for fn in sorted(os.listdir(OUT)):
        if fn.startswith(prefix) and fn.endswith('.json'):
            out += [r['id'] for r in json.load(open(os.path.join(OUT, fn)))['results']]
    return out


call_ids = sorted(set(ids_from('calls-search-')), key=int)
log('calls', len(call_ids))


def assoc(frm, to, ids, fname):
    key = f'assoc_{frm}_{to}'
    if state(key + '_done'):
        return
    st = state(key) or {'i': 0, 'n': 0}
    while st['i'] < len(ids):
        chunk = ids[st['i']:st['i'] + 1000]
        v = hs.req('POST', f'/crm/v4/associations/{frm}/{to}/batch/read', {'inputs': [{'id': i} for i in chunk]})
        st['n'] += 1
        wjson(f'{fname}-{st["n"]:04d}.json', v)
        st['i'] += len(chunk)
        state(key, st)
    state(key + '_done', True)


def to_ids(fname):
    s = set()
    for fn in os.listdir(OUT):
        if fn.startswith(fname + '-') and fn.endswith('.json'):
            for r in json.load(open(os.path.join(OUT, fn))).get('results', []):
                for t in r.get('to', []):
                    s.add(str(t['toObjectId']))
    return s


# 3. 関連（通話→取引・通話→コンタクト・コンタクト→取引）
assoc('calls', 'deals', call_ids, 'assoc-calls-deals')
assoc('calls', 'contacts', call_ids, 'assoc-calls-contacts')
contact_ids = sorted(to_ids('assoc-calls-contacts'), key=int)
assoc('contacts', 'deals', contact_ids, 'assoc-contacts-deals')

# 4. 取引の ID（対象のパイプラインで since 以降に更新されたもの。上限なし）
if not state('dealsearch_done'):
    ids_file = os.path.join(WORK, 'dealsearch_ids.txt')

    def dpage(n, v):
        with open(ids_file, 'a') as f:
            f.write(''.join(r['id'] + '\n' for r in v['results']))
    keyset('deals', [{'propertyName': 'pipeline', 'operator': 'IN', 'values': P},
                     {'propertyName': 'hs_lastmodifieddate', 'operator': 'GTE', 'value': S}],
           ['pipeline'], 'dealsearch', dpage)
    state('dealsearch_done', True)
ids_path = os.path.join(WORK, 'dealsearch_ids.txt')
searched = set(l.strip() for l in open(ids_path) if l.strip()) if os.path.exists(ids_path) else set()
deal_ids = sorted(searched | to_ids('assoc-calls-deals') | to_ids('assoc-contacts-deals'), key=int)
if DEAL_IDS:
    deal_ids = sorted({l.strip() for l in open(DEAL_IDS) if l.strip()}, key=int)
log('deal_ids', len(deal_ids), 'modified', len(searched))

# 5. 取引の batch read（履歴つき、50 件ずつ）。名前は消し、履歴の出どころのメールは消す
if not state('deals_done'):
    st = state('deals') or {'i': 0, 'n': 0}
    while st['i'] < len(deal_ids):
        chunk = deal_ids[st['i']:st['i'] + 50]
        v = hs.req('POST', '/crm/v3/objects/deals/batch/read',
                   {'inputs': [{'id': i} for i in chunk], 'properties': DP + ['dealname'], 'propertiesWithHistory': DH})
        # 練習の取引 (HR_HR の練習の枠。名前に【練習】が入る) は数えない
        v['results'] = [r for r in v.get('results', []) if '【練習】' not in (r['properties'].get('dealname') or '')]
        for r in v['results']:
            r['properties'].pop('dealname', None)
            for p, hist in (r.get('propertiesWithHistory') or {}).items():
                for h in hist:
                    for k in ('sourceId', 'sourceLabel'):
                        if h.get(k) and '@' in str(h[k]):
                            h[k] = None
        st['n'] += 1
        wjson(f'deals-batch-{st["n"]:04d}.json', v)
        st['i'] += len(chunk)
        state('deals', st)
    state('deals_done', True)
batch_ids = sorted(set(ids_from('deals-batch-')), key=int)
assoc('deals', 'companies', batch_ids, 'assoc-deals-companies')
assoc('deals', 'deals', batch_ids, 'assoc-deals-deals')

# 6. manifest（最後に書く）
nd = sum(len(json.load(open(os.path.join(OUT, f)))['results']) for f in os.listdir(OUT) if f.startswith('deals-batch-'))
nc = sum(len(json.load(open(os.path.join(OUT, f)))['results']) for f in os.listdir(OUT) if f.startswith('calls-search-'))
wjson('manifest.json', {'format': 1, 'since': SINCE, 'until': UNTIL, 'pipelines': P,
                        'accounting_pipelines': ['22417753'],
                        'fetched_at': datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ'),
                        'counts': {'deals': nd, 'calls': nc}})
log('done deals', nd, 'calls', nc, 'api_search', hs.calls['search'], 'api_other', hs.calls['other'])
