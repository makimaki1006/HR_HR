#!/usr/bin/env python3
"""作った実行ファイルを GitHub の Release (app-binaries) に置き、古い物を消す。

GitHub Actions (.github/workflows/release-binary.yml) の publish だけが動かす。
置く物は 1 コミットにつき 4 つ: rust_dashboard・consulting_sync・rikurozi_ops の -<commit>.gz と、SHA256SUMS-<commit>.txt。
SHA256SUMS は最後に置き、消すときは最初に消す (あれば必ずそろっている、という印にする)。
消すのは、この Release の中の、上の名前の物だけ。
"""

import json
import os
from datetime import datetime, timedelta, timezone
from pathlib import Path
import re
import subprocess
import sys

TAG = os.environ.get('BINARY_TAG', 'app-binaries')
KEEP = 10
BINARIES = ('rust_dashboard', 'consulting_sync', 'rikurozi_ops')
OURS = re.compile(r'^(?:(?:rust_dashboard|consulting_sync|rikurozi_ops)-([0-9a-f]{40})\.gz|SHA256SUMS-([0-9a-f]{40})\.txt)$')


def gh(*args, check=True):
    return subprocess.run(['gh', *args], check=check, text=True, stdout=subprocess.PIPE).stdout


def release_id():
    repo = os.environ['GH_REPO']
    found = subprocess.run(['gh', 'api', f'repos/{repo}/releases/tags/{TAG}', '--jq', '.id'],
                           text=True, capture_output=True)
    return found.stdout.strip() if found.returncode == 0 else None


def assets():
    repo = os.environ['GH_REPO']
    lines = gh('api', '--paginate', f'repos/{repo}/releases/{release_id()}/assets?per_page=100',
               '--jq', '.[] | {id, name, created_at, state} | tojson')
    found = []
    for line in lines.splitlines():
        asset = json.loads(line)
        match = OURS.match(asset['name'])
        if match:
            asset['commit'] = match[1] or match[2]
            asset['is_sums'] = bool(match[2])
            found.append(asset)
    return found


def prune(current):
    found = assets()
    complete = sorted((a for a in found if a['is_sums']), key=lambda a: a['created_at'], reverse=True)
    keep = {a['commit'] for a in complete[:KEEP]} | {current}
    listed = {a['commit'] for a in complete}
    day_ago = (datetime.now(timezone.utc) - timedelta(days=1)).strftime('%Y-%m-%dT%H:%M:%SZ')
    for asset in sorted(found, key=lambda a: not a['is_sums']):
        if asset['commit'] in keep:
            continue
        # SHA256SUMS の無い物は、別の回が置いている途中かもしれない。1 日たってから消す
        if asset['commit'] not in listed and asset['created_at'] > day_ago:
            continue
        print(f"消す: {asset['name']} ({asset['created_at']})")
        # 同時に走った別の回が先に消していることがあるので、失敗しても続ける
        gh('api', '-X', 'DELETE', f"repos/{os.environ['GH_REPO']}/releases/assets/{asset['id']}", check=False)


def main():
    commit, folder = sys.argv[1], Path(sys.argv[2])
    if not re.fullmatch(r'[0-9a-f]{40}', commit):
        sys.exit(f'コミットの番号が正しくありません: {commit}')
    sums = folder / f'SHA256SUMS-{commit}.txt'
    files = [folder / f'{name}-{commit}.gz' for name in BINARIES]
    for path in [*files, sums]:
        if not path.is_file():
            sys.exit(f'置く物がありません: {path}')

    if release_id() is None:
        # 「最新の Release」は DB のものなので、こちらは最新にしない
        gh('release', 'create', TAG, '--prerelease', '--latest=false', '--title', 'アプリの実行ファイル (自動)',
           '--notes', 'GitHub Actions の Release binary が main のコミットごとに置く。本番の画像はここから取る。手で変えない。',
           check=False)
        if release_id() is None:
            sys.exit('Release を作れませんでした')

    if any(a['commit'] == commit and a['is_sums'] and a['state'] == 'uploaded' for a in assets()):
        # 置き直すと、取っている途中の画像と食い違うので、もうあれば触らない
        print(f'{commit} はもう置いてあります')
    else:
        gh('release', 'upload', TAG, *map(str, files), '--clobber')
        gh('release', 'upload', TAG, str(sums), '--clobber')
        print(f'{commit} を置きました')
    prune(commit)


if __name__ == '__main__':
    main()
