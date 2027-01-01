"""RL40: HubSpot の会議の案内（取引のメールの Zoom 会議 ID・商談日の履歴・HubSpot の会議）を書き出す。
読むだけ。書き出しの形は HR_HR の docs/rikurozi_ops/data-request.md 7 章。
使い方: python3 -I export_invitations.py OUT WORK SINCE UNTIL [--limit-deals N]
メール本文はここで Zoom 会議 ID と宛名を取り出すのにだけ使い、ファイルには書かない。取引名は書く（判定にだけ使う）。鍵・本文はログに出さない。
"""
import sys, os, json, re, datetime, html
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from apis import HubSpot
hs = HubSpot()
req, CALLS = hs.req, hs.calls
OUT, WORK, SINCE, UNTIL = sys.argv[1:5]
LIMIT = int(sys.argv[sys.argv.index('--limit-deals')+1]) if '--limit-deals' in sys.argv else None
os.makedirs(OUT, exist_ok=True); os.chmod(OUT, 0o700); os.makedirs(WORK, exist_ok=True); os.chmod(WORK, 0o700)
P = ['default','753186575','21724969','62583420','913508269','21596025','22417753']
JST = datetime.timezone(datetime.timedelta(hours=9))
def jst_ms(d, add_days=0):
    t = datetime.datetime.fromisoformat(d).replace(tzinfo=JST) + datetime.timedelta(days=add_days)
    return str(int(t.timestamp()*1000))
# 商談日は日付の項目（UTC 0 時の ms）。期間の 31 日前から（前の回のメールを拾うため）。
SCHED_FROM = str(int(datetime.datetime.fromisoformat(SINCE).replace(tzinfo=datetime.timezone.utc).timestamp()*1000) - 31*86400*1000)
# #577（src/deal_note/worker.rs）と同じ正規表現
ZOOM_ID_RE = re.compile(r'(?i)(?:[a-z0-9-]+\.)?zoom\.us/(?:j|w|s)/(\d{9,12})')
TAG_RE = re.compile(r'<[^>]+>')
ATENA_RE = re.compile(r'(?m)^[　\s]*((?:株式会社|有限会社|合同会社|医療法人|社会福祉法人|一般社団法人|協同組合).{0,20}?)?[　\s]*([^\s　]{1,12})(様|御中)')
def js_slice(s, n):
    out=[]; c=0
    for ch in s:
        c += 2 if ord(ch) > 0xFFFF else 1
        if c > n: break
        out.append(ch)
    return ''.join(out)
def log(*a): print(datetime.datetime.now().strftime('%H:%M:%S'), *a, flush=True)
def wjson(name, obj):
    tmp = os.path.join(OUT, name+'.tmp')
    with open(tmp, 'w', encoding='utf-8') as f: json.dump(obj, f, ensure_ascii=False)
    os.replace(tmp, os.path.join(OUT, name))
def iso(ms_or_text):
    if ms_or_text in (None, ''): return None
    s = str(ms_or_text)
    if s.isdigit():
        return datetime.datetime.fromtimestamp(int(s)/1000, datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
    try:
        t = datetime.datetime.fromisoformat(s.replace('Z', '+00:00'))
    except ValueError:
        return None
    return t.astimezone(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
def ymd(v):
    if v in (None, ''): return ''
    s = str(v)
    if s.isdigit():
        return datetime.datetime.fromtimestamp(int(s)/1000, datetime.timezone.utc).strftime('%Y-%m-%d')
    return s[:10] if re.fullmatch(r'\d{4}-\d{2}-\d{2}.*', s) else None
STATS = {'deals':0,'deals_with_rooms':0,'emails':0,'emails_with_id':0,'bad_schedule':0,'meetings_seen':0,'meetings_with_id_and_deal':0}
# 1. 商談日のある取引（keyset）
ids_path = os.path.join(WORK, 'deal_ids.txt')
if not os.path.exists(ids_path):
    last='0'; ids=[]
    while True:
        body={'filterGroups':[{'filters':[{'propertyName':'pipeline','operator':'IN','values':P},
            {'propertyName':'scheduled_business_meeting_date','operator':'GTE','value':SCHED_FROM},
            {'propertyName':'hs_object_id','operator':'GT','value':last}]}],
            'sorts':[{'propertyName':'hs_object_id','direction':'ASCENDING'}],'limit':200,'properties':['pipeline']}
        v=req('POST','/crm/v3/objects/deals/search',body,'search'); res=v.get('results',[])
        if not res: break
        ids += [r['id'] for r in res]; last=res[-1]['id']
    open(ids_path,'w').write('\n'.join(ids))
deal_ids=[l for l in open(ids_path).read().split('\n') if l]
if LIMIT: deal_ids=deal_ids[:LIMIT]
log('deals with schedule', len(deal_ids))
# 2. 取引 → メール の関連、メール本文から会議 ID と宛名、商談日・時刻の履歴（100 件ずつ。途中から続けられる）
st_path=os.path.join(WORK,'state-inv.json')
st=json.load(open(st_path)) if os.path.exists(st_path) else {'i':0,'n':0}
if st['i'] and os.path.exists(os.path.join(WORK,'stats-inv.json')): STATS.update(json.load(open(os.path.join(WORK,'stats-inv.json'))))
while st['i'] < len(deal_ids):
    chunk=deal_ids[st['i']:st['i']+50]
    a=req('POST','/crm/v4/associations/deals/emails/batch/read',{'inputs':[{'id':i} for i in chunk]})
    emails={}
    for r in a.get('results',[]):
        frm=str(r['from']['id']); emails[frm]=[str(t['toObjectId']) for t in r.get('to',[])]
        if r.get('paging'): STATS.setdefault('email_assoc_paging',0); STATS['email_assoc_paging']+=1
    all_e=sorted({e for l in emails.values() for e in l}, key=int)
    props={}
    for k in range(0,len(all_e),100):
        b=req('POST','/crm/v3/objects/emails/batch/read',{'inputs':[{'id':i} for i in all_e[k:k+100]],
            'properties':['hs_email_text','hs_email_html','hs_email_subject','hs_timestamp','hs_email_direction']})
        for r in b.get('results',[]): props[str(r['id'])]=r.get('properties') or {}
    d=req('POST','/crm/v3/objects/deals/batch/read',{'inputs':[{'id':i} for i in chunk],'properties':['pipeline','dealname'],
        'propertiesWithHistory':['scheduled_business_meeting_date','jikan']})
    hist={str(r['id']):(r.get('propertiesWithHistory') or {}) for r in d.get('results',[])}
    # 取引名は結び付けの判定にだけ使う（2026-12-21 オーナー決定）。ログには出さない。
    names={str(r['id']):((r.get('properties') or {}).get('dealname') or None) for r in d.get('results',[])}
    out=[]
    for did in chunk:
        STATS['deals']+=1
        rooms={}; persons=[]
        # 古い順に読む（#577 は「会議 ID が見つかった後の外向きメール」から宛名を取る）
        el=sorted(emails.get(did,[]), key=lambda e:(props.get(e,{}).get('hs_timestamp') or '', int(e)))
        found=False
        for e in el:
            p=props.get(e)
            if p is None: continue
            STATS['emails']+=1
            g=lambda k:(p.get(k) or '')
            ids=ZOOM_ID_RE.findall(' '.join([g('hs_email_text'),g('hs_email_html'),g('hs_email_subject')]))[:500]
            ts=iso(g('hs_timestamp'))
            if ids: STATS['emails_with_id']+=1
            for mid in ids:
                cur=rooms.get(mid)
                if ts and (cur is None or ts>cur): rooms[mid]=ts
                elif cur is None: rooms[mid]=None
            found = found or bool(ids)
            if not found or g('hs_email_direction')!='EMAIL': continue
            src=g('hs_email_text') or g('hs_email_html')
            head=js_slice(TAG_RE.sub(' ',src),400)
            m=ATENA_RE.search(head)
            if m and m.group(2) and m.group(2) not in persons: persons.append(m.group(2))
        if not rooms: continue
        STATS['deals_with_rooms']+=1
        h=hist.get(did,{})
        sched=[]
        for x in h.get('scheduled_business_meeting_date',[]):
            v=ymd(x.get('value')); at=iso(x.get('timestamp'))
            if v is None or at is None: STATS['bad_schedule']+=1; continue
            sched.append({'value':v,'at':at})
        jik=[{'value':(x.get('value') or ''),'at':iso(x.get('timestamp'))} for x in h.get('jikan',[]) if iso(x.get('timestamp'))]
        out.append({'deal_id':did,'deal_name':names.get(did),'rooms':[{'meeting_id':k,'last_email_at':v} for k,v in sorted(rooms.items())],
                    'recipients':persons,'schedule':sched,'jikan':jik})
    st['n']+=1; wjson(f"invitations-{st['n']:04d}.json",{'deals':out})
    st['i']+=len(chunk); json.dump(st,open(st_path+'.tmp','w')); os.replace(st_path+'.tmp',st_path)
    json.dump(STATS,open(os.path.join(WORK,'stats-inv.json'),'w'))
    if st['n']%10==0: log('deals',st['i'],'/',len(deal_ids),'with_rooms',STATS['deals_with_rooms'],'api',CALLS)
# 3. HubSpot の会議（Zoom の会議 ID があり、取引に付いているもの）
if not os.path.exists(os.path.join(OUT,'meetings-0001.json')):
    last='0'; ms=[]
    S=jst_ms(SINCE); U=jst_ms(UNTIL,1)
    while True:
        body={'filterGroups':[{'filters':[{'propertyName':'hs_meeting_start_time','operator':'GTE','value':S},
            {'propertyName':'hs_meeting_start_time','operator':'LT','value':U},
            {'propertyName':'hs_object_id','operator':'GT','value':last}]}],
            'sorts':[{'propertyName':'hs_object_id','direction':'ASCENDING'}],'limit':200,
            'properties':['hs_meeting_start_time','hs_lastmodifieddate','hs_video_conference_url','hs_meeting_location','hs_meeting_external_url']}
        v=req('POST','/crm/v3/objects/meetings/search',body,'search'); res=v.get('results',[])
        if not res: break
        for r in res:
            STATS['meetings_seen']+=1; p=r.get('properties') or {}
            ids=ZOOM_ID_RE.findall(' '.join((p.get(k) or '') for k in ['hs_video_conference_url','hs_meeting_location','hs_meeting_external_url']))
            if ids: ms.append({'id':str(r['id']),'meeting_id':ids[0],'start_time':iso(p.get('hs_meeting_start_time')),'updated_at':iso(p.get('hs_lastmodifieddate'))})
        last=res[-1]['id']
    out=[]
    for k in range(0,len(ms),1000):
        a=req('POST','/crm/v4/associations/meetings/deals/batch/read',{'inputs':[{'id':m['id']} for m in ms[k:k+1000]]})
        to={str(r['from']['id']):[str(t['toObjectId']) for t in r.get('to',[])] for r in a.get('results',[])}
        for m in ms[k:k+1000]:
            if to.get(m['id']) and m['start_time']:
                m['deal_ids']=to[m['id']]; out.append(m)
    STATS['meetings_with_id_and_deal']=len(out)
    wjson('meetings-0001.json',{'meetings':out})
# 4. manifest（最後に書く）
nd=sum(len(json.load(open(os.path.join(OUT,f)))['deals']) for f in os.listdir(OUT) if f.startswith('invitations-') and f.endswith('.json'))
nm=sum(len(json.load(open(os.path.join(OUT,f)))['meetings']) for f in os.listdir(OUT) if f.startswith('meetings-') and f.endswith('.json'))
wjson('manifest.json',{'format':1,'kind':'hubspot_invitations','since':SINCE,'until':UNTIL,
    'fetched_at':datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ'),'counts':{'deals':nd,'meetings':nm}})
json.dump(STATS,open(os.path.join(WORK,'stats-inv.json'),'w'))
log('MANIFEST deals',nd,'meetings',nm,'stats',STATS,'api',CALLS)
