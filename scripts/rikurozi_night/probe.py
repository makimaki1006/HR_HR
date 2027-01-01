#!/usr/bin/env python3
"""毎朝の数を Render の cron で動かせるかを、1 回だけ測る (docs/rikurozi_ops/night-cron.md)。

測るもの: 一時の置き場に何 GB 書けるか・メモリがどこまで使えるか・DB の作成と圧縮と暗号化にかかる時間。
- 中身は全部この場で作る作り物。鍵・環境変数・ネットワークは使わない。
- 自分で作った一時フォルダの中だけに書き、終わり方によらず消す。時間の上限を過ぎたら、そこで終える。
- 置き場やメモリの上限を超えると機械ごと止められることがある。そのときも最後の 1 行までの数字が残るよう、
  1 段ごとにログへ出す。

終わりの番号: 0 = 測り終えた (足りるかどうかは最後の RESULT の行)、1 = 途中で測れなくなった。
"""
import argparse
import hashlib
import os
import random
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time

MIB = 1 << 20
GIB = 1 << 30
T0 = time.monotonic()
CGROUP = '/sys/fs/cgroup'


class TimeUp(Exception):
    pass


def say(text):
    print(f'{time.monotonic() - T0:7.1f}s {text}', flush=True)


def read(path):
    try:
        with open(path, encoding='utf-8') as f:
            return f.read().strip()
    except OSError:
        return '-'


def cgroup(name):
    """cgroup v2 の値。無ければ v1 の同じ意味の値。"""
    v1 = {'memory.max': 'memory/memory.limit_in_bytes', 'memory.peak': 'memory/memory.max_usage_in_bytes',
          'cpu.max': 'cpu/cpu.cfs_quota_us'}
    value = read(f'{CGROUP}/{name}')
    return value if value != '-' or name not in v1 else read(f'{CGROUP}/{v1[name]}')


def free(path):
    s = os.statvfs(path)
    return s.f_bavail * s.f_frsize


def mount_of(path):
    """path が載っている場所の種類 (tmpfs ならメモリの上なので、置き場としては使えない)。"""
    best = ('', '-')
    for line in read('/proc/mounts').splitlines():
        _, point, kind = line.split()[:3]
        if os.path.realpath(path).startswith(point) and len(point) >= len(best[0]):
            best = (point, kind)
    return best[1]


def machine(root):
    mem_total = next((l.split()[1] for l in read('/proc/meminfo').splitlines() if l.startswith('MemTotal')), '-')
    say(f'machine cpus={os.cpu_count()} cpu_max={cgroup("cpu.max")!r} memory_max={cgroup("memory.max")} '
        f'host_mem_kib={mem_total}')
    for path in dict.fromkeys([root, '/tmp', '/var/tmp', '/']):
        if os.path.isdir(path):
            say(f'place {path} fs={mount_of(path)} free_gib={free(path) / GIB:.1f}')


def hold_memory(mib, step):
    """子の仕事: step MiB ずつ本当に触って mib まで持ち、標準入力が閉じるまで待つ。"""
    blocks = []
    for total in range(step, mib + 1, step):
        block = bytearray(step * MIB)
        block[::4096] = b'\1' * len(block[::4096])
        blocks.append(block)
        print(total, flush=True)
    sys.stdin.read()


def start_holder(mib, step=128):
    """メモリを持つ子を始め、持てた量 (MiB) と子を返す。途中で止められたら、そこまでの量。"""
    child = subprocess.Popen([sys.executable, '-I', __file__, '--hold', str(mib), '--hold-step', str(step)],
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    got = 0
    while got < mib:
        line = child.stdout.readline()
        if not line:
            break
        got = int(line)
        say(f'memory held_mib={got}')
    return got, child


def stop(child):
    if child.poll() is None:
        child.kill()
    child.wait()


def make_db(path, size):
    """毎朝の数の DB に似せた作り物 (長めの JSON の行・見出しの表・索引)。乱数と決まり文句を混ぜ、縮み方も似せる。"""
    rnd = random.Random(1)
    db = sqlite3.connect(path)
    db.execute('PRAGMA journal_mode=WAL')
    db.execute('CREATE TABLE raw (id INTEGER PRIMARY KEY, k TEXT, body TEXT)')
    db.execute('CREATE INDEX raw_k ON raw (k)')
    n = 0
    while os.path.getsize(path) < size:
        rows = []
        for _ in range(20000):
            n += 1
            rows.append((n, f'k{rnd.getrandbits(40):010x}', '{' + ','.join(
                f'"item_{i}":{{"value":"{rnd.getrandbits(64):016x}","at":"2026-01-01T00:00:00Z","source":"synthetic"}}'
                for i in range(12)) + '}'))
        with db:
            db.executemany('INSERT INTO raw VALUES (?,?,?)', rows)
    # 取り込みに似せて、とびとびに書き直す (WAL が育つ)
    with db:
        db.execute("UPDATE raw SET body = replace(body, 'synthetic', 'updated') WHERE id % 20 = 0")
    wal = os.path.getsize(path + '-wal')
    db.execute('PRAGMA wal_checkpoint(TRUNCATE)')
    db.close()
    return n, wal


def sha256(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        while block := f.read(4 * MIB):
            h.update(block)
    return h.hexdigest()


def pipe(*commands, stdout):
    """コマンドをつないで流し、どれか 1 つでも失敗したら止める。"""
    children = []
    for i, command in enumerate(commands):
        last = i == len(commands) - 1
        children.append(subprocess.Popen(command, stdin=children[-1].stdout if children else subprocess.DEVNULL,
                                         stdout=stdout if last else subprocess.PIPE))
        if len(children) > 1:
            children[-2].stdout.close()
    try:
        failed = [c.args[0] for c in children if c.wait() != 0]
    finally:
        for c in children:
            stop(c)
    if failed:
        raise RuntimeError(f'失敗したコマンド: {failed}')


def db_round_trip(root, size):
    """DB を作る → 圧縮して暗号化する → 戻して同じかを見る。本番の 1 回でやることと同じ道具を使う。"""
    db, packed, back, key = (os.path.join(root, n) for n in ('ops.db', 'ops.db.zst.age', 'back.db', 'key'))
    t = time.monotonic()
    rows, wal = make_db(db, size)
    say(f'db made gib={os.path.getsize(db) / GIB:.2f} rows={rows} wal_gib={wal / GIB:.2f} '
        f'seconds={time.monotonic() - t:.0f}')
    subprocess.run(['age-keygen', '-o', key], check=True, stderr=subprocess.DEVNULL)
    public = subprocess.run(['age-keygen', '-y', key], check=True, text=True, stdout=subprocess.PIPE).stdout.strip()
    t = time.monotonic()
    with open(packed, 'wb') as f:
        pipe(['zstd', '-q', '-3', '-c', db], ['age', '-r', public], stdout=f)
    say(f'db packed gib={os.path.getsize(packed) / GIB:.2f} seconds={time.monotonic() - t:.0f}')
    t = time.monotonic()
    with open(back, 'wb') as f:
        pipe(['age', '-d', '-i', key, packed], ['zstd', '-q', '-d', '-c'], stdout=f)
    same = sha256(db) == sha256(back)
    say(f'db unpacked same={same} seconds={time.monotonic() - t:.0f}')
    for path in (db, packed, back, key):
        os.remove(path)
    if not same:
        raise RuntimeError('戻した DB が元と違います')


def fill(root, want, written=0):
    """written から want まで 256MiB ずつ書いて、書けた量を返す。空きが 1GiB を切る前に止める。"""
    block = bytearray(os.urandom(4 * MIB))
    first = written
    t = time.monotonic()
    while written < want:
        if free(root) < GIB + 256 * MIB:
            say('disk stop reason=free_below_1gib')
            break
        try:
            with open(os.path.join(root, f'fill-{written // (256 * MIB):04d}'), 'wb') as f:
                for i in range(64):
                    block[:16] = (written + i).to_bytes(16, 'big')
                    f.write(block)
                f.flush()
                os.fsync(f.fileno())
        except OSError as e:
            say(f'disk stop reason=errno_{e.errno}')
            break
        written += 256 * MIB
        if written % GIB == 0:
            say(f'disk written_gib={written // GIB} free_gib={free(root) / GIB:.1f} '
                f'mib_per_s={(written - first) / MIB / (time.monotonic() - t):.0f}')
    return written


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--dir', default='/work', help='一時フォルダを作る場所 (/tmp は別の小さい上限が付いていることがあるので避ける)')
    p.add_argument('--db-gib', type=float, default=3.0, help='作り物の DB の大きさ')
    p.add_argument('--disk-gib', type=float, default=12.0, help='書けるかを試す量の上限')
    p.add_argument('--settle', type=int, default=150, help='書いたまま待つ秒数')
    p.add_argument('--memory-mib', type=int, default=1536, help='使えるかを試すメモリの上限')
    p.add_argument('--need-disk-gib', type=float, default=10.0, help='足りると見なす置き場')
    p.add_argument('--need-memory-mib', type=int, default=1280, help='足りると見なすメモリ')
    p.add_argument('--time-limit', type=int, default=1500, help='全体の時間の上限 (秒)')
    p.add_argument('--hold', type=int, help=argparse.SUPPRESS)
    p.add_argument('--hold-step', type=int, default=128, help=argparse.SUPPRESS)
    a = p.parse_args()
    if a.hold:
        return hold_memory(a.hold, a.hold_step)

    def time_up(signum, _frame):
        signal.alarm(0)
        raise TimeUp(signal.Signals(signum).name)
    for s in (signal.SIGALRM, signal.SIGTERM, signal.SIGINT):
        signal.signal(s, time_up)
    signal.alarm(a.time_limit)

    memory = written = held = 0
    db_ok = False
    holders = []
    problem = 'none'
    root = tempfile.mkdtemp(prefix='rikurozi-night-probe-', dir=a.dir)
    try:
        machine(root)
        # 1. メモリだけ
        memory, child = start_holder(a.memory_mib)
        holders.append(child)
        stop(child)
        # 2. DB の作成・圧縮・暗号化
        db_round_trip(root, int(a.db_gib * GIB))
        db_ok = True
        # 3. 取り込みの段に似せて、メモリを持ったまま置き場を埋める
        _, child = start_holder(min(a.need_memory_mib, memory), step=min(a.need_memory_mib, memory) or 1)
        holders.append(child)
        # 上限を超えた機械は、書いた瞬間でなく 1〜2 分おきの見回りで止められることがある。書いたまま待って確かめる
        for goal in sorted({min(a.need_disk_gib, a.disk_gib), a.disk_gib}):
            written = fill(root, int(goal * GIB), written)
            say(f'disk holding gib={written / GIB:.2f} seconds={a.settle}')
            time.sleep(a.settle)
            held = written
            say(f'disk held gib={held / GIB:.2f}')
            if child.poll() is not None:
                problem = 'memory_lost_while_writing'
                break
            if written < int(goal * GIB):
                break
    except TimeUp as e:
        problem = f'stopped_{e}'
    except Exception as e:  # noqa: BLE001  測れなくなった理由を 1 行残して、必ず片付けて終わる
        problem = type(e).__name__
        say(f'error {type(e).__name__}: {e}')
    finally:
        signal.alarm(0)
        for child in holders:
            stop(child)
        shutil.rmtree(root, ignore_errors=True)
    enough = (problem == 'none' and db_ok and held >= a.need_disk_gib * GIB and memory >= a.need_memory_mib)
    say(f'RESULT enough={"yes" if enough else "no"} disk_gib={held / GIB:.2f} memory_mib={memory} '
        f'db_round_trip={"ok" if db_ok else "no"} memory_peak={cgroup("memory.peak")} problem={problem} '
        f'cleaned={"no" if os.path.exists(root) else "yes"}')
    return 0 if problem == 'none' else 1


if __name__ == '__main__':
    sys.exit(main())
