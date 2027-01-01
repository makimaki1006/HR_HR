#!/usr/bin/env python3
"""Render で作った数と、Mac の毎朝の数を比べる (docs/rikurozi_ops/night-cron.md)。

使い方 (Mac): python3 -I compare.py --mac <毎朝の処理の場所> --out <結果を残す場所> [--until YYYY-MM-DD] [--env-file <鍵のファイル>]
- Mac の側は読むだけ。R2 も読むだけ (読むだけの鍵でよい)。
- 残すのは件数と合計だけ (名前・ID は残さない)。<日>.json と、1 日 1 行の history.csv。
- 合っていれば、見張りへ「合った」を送る。合わない・比べられない日は送らないので、朝の知らせでオーナーだけに出る。

終わりの番号: 0 = 合った、1 = 合わない、2 = 比べられない (どちらかがまだ無い・設定が足りない)。
"""
import argparse
import collections
import csv
import datetime
import json
import os
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import night  # noqa: E402
import store  # noqa: E402

HEARTBEAT = '毎朝の数が Mac と合った'
# 合ったとみなす線 (仮)。読む時刻が違うので、その間に HubSpot で変わった分は違ってよい
VALUE_ABS, VALUE_RATE, ROW_RATE = 2, 0.005, 0.98
GOAL_DAYS = 7  # 営業日で数える。休みの日は動きがほとんど無く、合っても確かめたことにならない
# 比べない物: FB の記録 (Render はシートを読まない) と、毎回の動き方そのものを見る見張り (R5)・FB の見張り (R18)
SKIP_FILES = {'watch/watch_feedback.csv'}
SKIP_RULES = {'R5', 'R18'}
ENV = (*store.R2_ENV, 'RIKUROZI_NIGHT_AGE_KEY', 'RIKUROZI_NIGHT_HEARTBEAT_URL', 'RIKUROZI_NIGHT_HEARTBEAT_TOKEN')


def read_env(path):
    """鍵のファイルから、要る名前だけを環境変数に入れる。"""
    with open(path, encoding='utf-8') as f:
        for line in f:
            k, eq, v = line.strip().partition('=')
            if eq and k in ENV:
                os.environ[k] = v.strip().strip('"').strip("'")


def tables(root):
    out = {}
    for folder, _, files in os.walk(root):
        for name in files:
            path = os.path.join(folder, name)
            rel = os.path.relpath(path, root)
            if name.endswith('.csv') and rel not in SKIP_FILES:
                with open(path, encoding='utf-8-sig', newline='') as f:
                    rows = [r for r in csv.DictReader(f) if r.get('rule') not in SKIP_RULES]
                out[rel] = rows
    return out


def totals(data):
    """ユニット・部門の合計 (進み具合の表)。人ごとの行は名前の代わりの ID を含むので、合計だけにする。"""
    out = collections.defaultdict(float)
    for r in data.get('summary/progress.csv', []):
        if r['scope_type'] != 'member' and r['actual']:
            out[f'{r["scope_type"]}:{r["metric"]}'] += float(r['actual'])
    return out


def compare(mac, render):
    """(ファイルごとの行の一致, 合計ごとの値, 合わない所の名前)"""
    files, values, bad = {}, {}, []
    for rel in sorted(set(mac) | set(render)):
        a, b = (collections.Counter(tuple(r.items()) for r in side.get(rel, [])) for side in (mac, render))
        same, rows = sum((a & b).values()), max(sum(a.values()), sum(b.values()))
        files[rel] = {'mac': sum(a.values()), 'render': sum(b.values()), 'same': same}
        if (rel in mac) != (rel in render) or rows - same > max(VALUE_ABS, rows * (1 - ROW_RATE)):
            bad.append(rel)
    x, y = totals(mac), totals(render)
    for k in sorted(set(x) | set(y)):
        values[k] = {'mac': x.get(k, 0), 'render': y.get(k, 0)}
        if abs(x.get(k, 0) - y.get(k, 0)) > max(VALUE_ABS, abs(x.get(k, 0)) * VALUE_RATE):
            bad.append(k)
    if not x:
        bad.append('summary/progress.csv の合計が無い')
    return files, values, bad


def fetch(until, work):
    """その日の Render の数を下ろしてほどく。まだ無ければ None。"""
    r2 = store.R2(os.environ)
    keys = sorted(r2.keys(f'numbers/{until}-'))
    if not keys:
        return None
    packed, tar = os.path.join(work, 'n.age'), os.path.join(work, 'n.tar')
    r2.get_file(keys[-1], packed)
    with open(tar, 'wb') as f:
        store.Box(work, secret=os.environ['RIKUROZI_NIGHT_AGE_KEY']).unpack(packed, f)
    subprocess.run(['tar', '-C', work, '-xf', tar], check=True)
    return os.path.join(work, 'export')


def mac_done(root, until):
    try:
        with open(os.path.join(root, 'logs', f'{until}.log'), encoding='utf-8', errors='replace') as f:
            last = [line for line in f if ' RESULT ' in line]
    except OSError:
        return False
    return bool(last) and ' RESULT ok ' in last[-1]


def days_off(root, until):
    """Mac がその日に使った休みの表 (祝日と会社の休み)。"""
    with open(os.path.join(root, 'runs', until, 'holidays.csv'), encoding='utf-8-sig', newline='') as f:
        return {r['day'] for r in csv.DictReader(f)}


def streak(history, until, off):
    """until から前へ、続けて合った間の営業日の数。休みの日は数えないが、合わなければそこで切れる。"""
    days, d = 0, datetime.date.fromisoformat(until)
    while history.get(d.isoformat()) == '合った':
        days += d.weekday() < 5 and d.isoformat() not in off
        d -= datetime.timedelta(days=1)
    return days


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--mac', required=True)
    p.add_argument('--out', required=True)
    p.add_argument('--until')
    p.add_argument('--env-file')
    a = p.parse_args()
    os.umask(0o077)
    if a.env_file:
        read_env(a.env_file)
    until = a.until or (datetime.datetime.now(night.JST).date() - datetime.timedelta(days=1)).isoformat()
    missing = [k for k in ENV[:5] if not os.environ.get(k, '').strip()]
    if missing:
        print(f'比べられない: 設定が足りない {",".join(missing)}')
        return 2
    work = tempfile.mkdtemp(prefix='rikurozi-compare-')
    try:
        reason = None if mac_done(a.mac, until) else 'Mac の回が終わっていない'
        render = None
        if not reason:
            try:
                render = fetch(until, work)
                reason = None if render else 'Render の数がまだ無い'
            except (store.StoreError, subprocess.CalledProcessError) as e:
                reason = str(e) if isinstance(e, store.StoreError) else 'ほどけない'
        files, values, bad = ({}, {}, []) if reason else compare(
            tables(os.path.join(a.mac, 'runs', until, 'export')), tables(render))
    finally:
        shutil.rmtree(work, ignore_errors=True)
    verdict = '比べられない' if reason else '合わない' if bad else '合った'

    os.makedirs(a.out, exist_ok=True)
    with open(os.path.join(a.out, f'{until}.json'), 'w', encoding='utf-8') as f:
        json.dump({'until': until, 'verdict': verdict, 'reason': reason, 'bad': bad, 'values': values, 'files': files},
                  f, ensure_ascii=False, indent=1)
    path = os.path.join(a.out, 'history.csv')
    history = {}
    if os.path.exists(path):
        with open(path, encoding='utf-8', newline='') as f:
            history = {r['until']: r for r in csv.DictReader(f)}
    same, rows = (sum(v[k] for v in files.values()) for k in ('same', 'mac'))
    history[until] = {'until': until, 'verdict': verdict, 'rows_mac': rows, 'rows_same': same,
                      'bad': ' / '.join(bad) or reason or ''}
    with open(path + '.tmp', 'w', encoding='utf-8', newline='') as f:
        w = csv.DictWriter(f, ['until', 'verdict', 'rows_mac', 'rows_same', 'bad'])
        w.writeheader()
        w.writerows(history[d] for d in sorted(history))
    os.replace(path + '.tmp', path)
    days = 0 if verdict != '合った' else streak(
        {k: v['verdict'] for k, v in history.items()}, until, days_off(a.mac, until))

    print(f'{until} {verdict} (同じ行 {same} / Mac の行 {rows}、続けて合った営業日 {days} / {GOAL_DAYS})')
    for k, v in values.items():
        print(f'  {k}: Mac {v["mac"]:g} / Render {v["render"]:g}')
    for b in bad:
        print(f'  合わない: {b}')
    if reason:
        print(f'  理由: {reason}')
    if verdict == '合った':
        night.heartbeat(HEARTBEAT)
    return {'合った': 0, '合わない': 1}.get(verdict, 2)


if __name__ == '__main__':
    sys.exit(main())
