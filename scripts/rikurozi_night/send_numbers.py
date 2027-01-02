#!/usr/bin/env python3
"""毎朝の数のうち、人ごと・日ごとの 5 つの数だけを HR_HR に送る (docs/rikurozi_ops/night-cron.md 8 章)。

使い方: python3 -I send_numbers.py --db <ops.db> [--env-file <鍵のファイル>] [--out <書き出すファイル>]
- DB は読むだけ。送るのは、社員の名前・HubSpot の担当者の番号・所属と、日ごとの架電・接触・アポ・商談・成約の数。
  顧客の名前・取引の番号・通話の中身は入れない。
- 期間は、数の最後の日の月から 4 か月前の 1 日まで (目標の案が前の 3 か月、1on1 の材料が前の 2 週を使う)。
- --out を付けると、送らずにファイルへ書く (手元の確かめ用)。

終わりの番号: 0 = 送れた (書けた)、1 = できなかった。画面には件数と理由だけを出す (名前・鍵は出さない)。
"""
import argparse
import datetime
import json
import os
import sqlite3
import sys
import time
import urllib.error
import urllib.request

ENV = ('FLOW_NUMBERS_URL', 'FLOW_NUMBERS_TOKEN')
METRICS = ('calls', 'contacts', 'appointments', 'meetings_held', 'won')


def read_env(path):
    """鍵のファイルから、要る名前だけを環境変数に入れる。"""
    with open(path, encoding='utf-8') as f:
        for line in f:
            k, eq, v = line.strip().removeprefix('export ').partition('=')
            if eq and k.strip() in ENV:
                os.environ[k.strip()] = v.strip().strip('"').strip("'")


def build(path):
    db = sqlite3.connect(f'file:{os.path.abspath(path)}?mode=ro', uri=True)
    db.execute('BEGIN')  # 途中で書き込みがあっても、同じ時点の中身を読む
    imports = db.execute('SELECT source, since, until FROM ops_handoff_imports ORDER BY 1, 2').fetchall()
    last = {s: max((u for x, _, u in imports if x == s), default='') for s in ('hubspot', 'zoom_phone')}
    until = min(last.values())
    if not until:
        raise ValueError('取り込みの台帳が空です')
    month = datetime.date.fromisoformat(until).replace(day=1)
    for _ in range(4):
        month = (month - datetime.timedelta(days=1)).replace(day=1)
    first = month.isoformat()
    people = {}
    for row in db.execute(
            '''SELECT p.member_id, p.display_name, COALESCE(u.department, p.department),
                      IFNULL(u.unit_id, ''), IFNULL(u.name, ''), IFNULL(p.left_on, '')
               FROM ops_members p
               LEFT JOIN ops_unit_memberships s ON s.member_id = p.member_id
                    AND s.valid_from <= ?1 AND (s.valid_to IS NULL OR s.valid_to > ?1)
               LEFT JOIN ops_units u ON u.unit_id = s.unit_id ORDER BY 1''', (until,)):
        people[row[0]] = dict(zip(('id', 'name', 'department', 'unit_id', 'unit', 'left_on'), row), owners=[], days=[])
    for owner, member in db.execute(
            "SELECT external_id, member_id FROM ops_member_identities WHERE source = 'hubspot_owner' ORDER BY 1"):
        if member in people:
            people[member]['owners'].append(owner)
    cols = ', '.join(f'MAX(IFNULL(SUM({m}), 0), 0)' for m in METRICS)
    for member, day, *n in db.execute(
            f'''SELECT member_id, day, {cols} FROM ops_v_member_daily_metrics
                WHERE day >= ? AND day <= ? AND member_id IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2''', (first, until)):
        if any(n) and member in people:
            at = (datetime.date.fromisoformat(day) - month).days
            people[member]['days'].append([at, *(int(x) for x in n)])
    db.close()
    return {'version': 1, 'from': first, 'until': until, 'imports': imports, 'people': list(people.values())}


class Redirected(ValueError):
    """ほかの URL に回された (回された先へ鍵を送らないよう、追わない)。"""


class Refused(ValueError):
    """返事の中身が違う (もう一度送っても同じなので、やり直さない)。"""


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise Redirected


def accepted(raw):
    """受け取った口の返事か。ログイン画面などの 200 を「送れた」としない。"""
    try:
        v = json.loads(raw)
    except ValueError:
        return False
    return isinstance(v, dict) and v.get('ok') is True


def send(body):
    url, token = (os.environ.get(k, '').strip() for k in ENV)
    if not url or not token:
        raise ValueError('FLOW_NUMBERS_URL か FLOW_NUMBERS_TOKEN がありません')
    if not url.startswith('https://'):
        raise ValueError('FLOW_NUMBERS_URL が https:// で始まっていません')
    opener = urllib.request.build_opener(NoRedirect)
    for left in (2, 1, 0):
        try:
            req = urllib.request.Request(url, data=body, method='POST', headers={
                'Content-Type': 'application/json', 'X-Api-Token': token})
            with opener.open(req, timeout=60) as r:
                raw = r.read(10_000)
            if accepted(raw):
                return
            raise Refused('返事が受け取りの口のものではありません。FLOW_NUMBERS_URL を確かめてください')
        except Redirected:
            raise ValueError('ほかの URL に回されました。FLOW_NUMBERS_URL を確かめてください') from None
        except Refused:
            raise
        except urllib.error.HTTPError as e:
            if left == 0 or e.code < 500:
                raise ValueError(f'断られました (HTTP {e.code})') from None
        except (OSError, ValueError) as e:  # 文には URL や鍵が入りうるので、型だけを出す
            if left == 0:
                raise ValueError(f'つながりません ({type(e).__name__})') from None
        time.sleep(20)


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--db', required=True)
    p.add_argument('--env-file')
    p.add_argument('--out')
    a = p.parse_args()
    try:
        if a.env_file:
            read_env(a.env_file)
        data = build(a.db)
        body = json.dumps(data, ensure_ascii=False, separators=(',', ':')).encode()
        if a.out:
            with os.fdopen(os.open(a.out, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), 'wb') as f:
                f.write(body)
        else:
            send(body)
    except ValueError as e:
        print(f'send_numbers failed reason={e}')
        return 1
    except (OSError, sqlite3.Error) as e:
        print(f'send_numbers failed reason={type(e).__name__}')
        return 1
    print(f'send_numbers ok until={data["until"]} from={data["from"]} people={len(data["people"])} '
          f'days={sum(len(x["days"]) for x in data["people"])} bytes={len(body)}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
