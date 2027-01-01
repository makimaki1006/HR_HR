#!/usr/bin/env python3
"""Mac の毎朝の数の DB を、最初の版として R2 に置く (1 回だけ。docs/rikurozi_ops/night-cron.md)。

使い方 (Mac): python3 -I seed.py --db <ops.db> [--replace]
- 元の DB は読むだけ。先に手元へ写し、写し終えたらすぐ手を放す (送っている間、Mac の毎朝の処理を待たせない)。
- 使わない控えの表 (ops_raw_links) は、写しから落としてから送る。
- 環境変数: RIKUROZI_NIGHT_R2_* (書ける鍵) と RIKUROZI_NIGHT_AGE_KEY。age と zstd が要る。
"""
import argparse
import datetime
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import store  # noqa: E402


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--db', required=True)
    p.add_argument('--replace', action='store_true', help='もう版があっても、置いた物を最初の版として始め直す')
    a = p.parse_args()
    db = os.path.realpath(a.db)
    missing = [k for k in (*store.R2_ENV, 'RIKUROZI_NIGHT_AGE_KEY') if not os.environ.get(k, '').strip()]
    if missing:
        sys.exit(f'設定が足りません: {",".join(missing)}')
    now = datetime.datetime.now()
    if datetime.time(7, 0) <= now.time() <= datetime.time(8, 30):
        sys.exit('毎朝の処理が動く時間 (7:00〜8:30) なので始めません')
    if os.path.exists(os.path.join(os.path.dirname(os.path.dirname(db)), '.lock')):
        sys.exit('毎朝の処理が動いているので始めません')
    if shutil.disk_usage(tempfile.gettempdir()).free < 10 * 2**30:
        sys.exit('空きが 10GB 未満なので始めません')
    r2 = store.R2(os.environ)
    if r2.current() and not a.replace:
        sys.exit('もう版があります。始め直すときだけ --replace を付けてください')
    os.umask(0o077)
    work = tempfile.mkdtemp(prefix='rikurozi-seed-')
    lock = sqlite3.connect(f'file:{db}?mode=ro', uri=True, isolation_level=None)
    try:
        lock.execute('BEGIN')  # 読み終わるまで同じ中身を見る
        until = [lock.execute('SELECT MAX(until) FROM ops_handoff_imports WHERE source = ?', (s,)).fetchone()[0]
                 for s in ('hubspot', 'zoom_phone')]
        if not all(until):
            sys.exit('台帳が読めません')
        if os.path.exists(db + '-wal') and os.path.getsize(db + '-wal'):
            sys.exit('書き終えていない分 (-wal) があるので始めません')
        mine = os.path.join(work, 'seed.db')
        # 同じ場所の中なら一瞬で写る (APFS)。違う場所なら普通の写しになる
        if subprocess.run(['cp', '-c', db, mine], stderr=subprocess.DEVNULL).returncode:
            subprocess.run(['cp', db, mine], check=True)
        lock.close()
        store.trim(mine, print)
        box = store.Box(work, secret=os.environ['RIKUROZI_NIGHT_AGE_KEY'])
        store.publish(r2, box, mine, min(until), work, [])
        print(f'seed ok until={min(until)}')
    except store.StoreError as e:
        sys.exit(f'seed failed: {e}')
    finally:
        lock.close()
        shutil.rmtree(work, ignore_errors=True)


if __name__ == '__main__':
    main()
