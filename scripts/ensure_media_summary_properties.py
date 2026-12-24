#!/usr/bin/env python3
"""媒体の週ごとの実績の要約項目 (応募開始・無料の応募の直近4週) を求人 (0-420) に作る。

- 既定は dry-run (何も作らない)。--apply で不足分だけ作る。既存と定義が違えば、何も作らずに止まる (冪等)。
- グループは前例の項目 indeed_cost_last4w と同じ (改善管理)。内部名は HubSpot から読んで確かめる。
- 求人のレコードは読まない・書かない。必要な権限: 求人のプロパティ定義の読み取り (--apply は書き込みも)。
"""
import argparse
import json
import os
import sys
import urllib.error
import urllib.request
from pathlib import Path

API = 'https://api.hubapi.com/crm/v3/properties/0-420'
GROUP_SAMPLE = 'indeed_cost_last4w'

PROPERTIES = [
    ('indeed_apply_starts_last4w', 'Indeed 直近4週の応募開始', 'Indeed の直近4週の応募開始数の合計 (HR_HR が書く)'),
    ('indeed_organic_applications_last4w', 'Indeed 直近4週の無料の応募', 'Indeed の直近4週の無料(オーガニック)の応募数の合計 (HR_HR が書く)'),
    ('airwork_apply_starts_last4w', 'AirWork 直近4週の応募開始', 'AirWork の直近4週の応募開始数の合計 (HR_HR が書く)'),
    ('airwork_organic_applications_last4w', 'AirWork 直近4週の無料の応募', 'AirWork の直近4週の無料(オーガニック)の応募数の合計 (HR_HR が書く)'),
]


def token():
    value = os.environ.get('HUBSPOT_ACCESS_TOKEN', '').strip()
    if value:
        return value
    path = Path('/Users/s_fujimaki/Downloads/env')
    if path.is_file():
        for line in path.read_text().splitlines():
            name, sep, val = line.removeprefix('export ').partition('=')
            if sep and name.strip() == 'HUBSPOT_ACCESS_TOKEN':
                return val.strip().strip('"\'')
    raise RuntimeError('HUBSPOT_ACCESS_TOKEN が未設定です')


def request(key, method, suffix='', body=None):
    req = urllib.request.Request(
        API + suffix, method=method,
        headers={'Authorization': 'Bearer ' + key, 'Content-Type': 'application/json'},
        data=None if body is None else json.dumps(body, ensure_ascii=False).encode())
    try:
        with urllib.request.urlopen(req, timeout=30) as response:
            return json.load(response)
    except urllib.error.HTTPError as e:
        raise RuntimeError(f'プロパティ定義の API が失敗しました (応答番号 {e.code})') from None
    except (urllib.error.URLError, TimeoutError):
        raise RuntimeError('プロパティ定義の API へ接続できませんでした') from None


def compatible(found, wanted):
    return all(found.get(k) == wanted[k] for k in ('type', 'fieldType', 'groupName'))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--apply', action='store_true', help='不足しているプロパティだけを作成する (既定は dry-run)')
    args = parser.parse_args()
    key = token()
    existing = {p['name']: p for p in request(key, 'GET')['results']}
    archived = {p['name'] for p in request(key, 'GET', '?archived=true')['results']}
    group = (existing.get(GROUP_SAMPLE) or {}).get('groupName')
    if not group:
        raise RuntimeError(f'前例の項目 {GROUP_SAMPLE} が見つかりません。何も作らず停止します')
    print(json.dumps({'group_readable': group}, ensure_ascii=False))
    desired = [{'name': n, 'label': label, 'description': desc, 'type': 'number', 'fieldType': 'number',
                'groupName': group} for n, label, desc in PROPERTIES]
    for p in desired:
        name = p['name']
        if name in archived or (name in existing and not compatible(existing[name], p)):
            raise RuntimeError(f'{name} に同名の異なる定義 (またはアーカイブ済み) があります。何も作らず停止します')
    for p in desired:
        name = p['name']
        action = '既存の定義と一致' if name in existing else ('未作成 (dry-run)' if not args.apply else '作成')
        if name not in existing and args.apply:
            created = request(key, 'POST', body=p)
            if not compatible(created, p):
                raise RuntimeError(f'{name} の作成結果を確認できませんでした')
            action = '作成済み'
        print(json.dumps({'name': name, 'type': p['type'], 'fieldType': p['fieldType'],
                          'groupName': p['groupName'], 'result': action}, ensure_ascii=False))
    if not args.apply:
        print('dry-run です。作成するには --apply を付けて再実行してください')


if __name__ == '__main__':
    try:
        main()
    except RuntimeError as e:
        print(str(e), file=sys.stderr)
        sys.exit(1)
