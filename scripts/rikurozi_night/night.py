#!/usr/bin/env python3
"""毎朝の数を Render の cron で 1 回作る (docs/rikurozi_ops/night-cron.md)。

前の版の DB を R2 から下ろす → HubSpot・Zoom を読む → 取り込み・書き出し → 新しい版として置いて切り替える。
- 期間は DB の台帳から決まる。前の日に落ちていれば、次の回が抜けた日も合わせて読む。
- シートには書かない・読まない。書く所は、Mac と 7 日合ったあとに別に足す。
- 書くのは自分で作った一時フォルダと R2 だけ。終わり方によらず一時フォルダを消す。
- ログには件数・時間・段の名前だけを出す (名前・会社名・ID・鍵は出さない)。

終わりの番号: 0 = できた・もう済んでいる、1 = できなかった (R2 の版は前のまま)、2 = 設定が足りない、
3 = HubSpot を読まない時間帯なので始めなかった。
"""
import argparse
import csv
import datetime
import http.client
import json
import os
import resource
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import store  # noqa: E402

JST = datetime.timezone(datetime.timedelta(hours=9))
T0 = time.monotonic()
GIB = 1 << 30
READ_ENV = ('HUBSPOT_ACCESS_TOKEN', 'ZOOM_ACCOUNT_ID', 'ZOOM_CLIENT_ID', 'ZOOM_CLIENT_SECRET',
            'RIKUROZI_NIGHT_ZOOM_DEPTS', 'RIKUROZI_NIGHT_INTERNAL_DOMAINS')
NEED_ENV = (*store.R2_ENV, 'RIKUROZI_NIGHT_AGE_KEY', 'RIKUROZI_NIGHT_COMPANY_HOLIDAYS')
HEARTBEAT = '毎朝の数（Render）'
# 月の費用の見込みが線の内の回だけ送る。超えると届かなくなり、朝の知らせでオーナーだけに出る
COST_HEARTBEAT = '毎朝の数の費用が月3.4ドルの内'
COST_LIMIT = 3.4
# 新しい DB がある回だけ送る。2 回続けてできないと届かなくなり、朝の知らせに、手当てごと名前が出る
SEED_HEARTBEAT = '毎朝の数の DB が2日より新しい（出たら Mac の DB を置き直す）'
SEED_DAYS = 3  # 前の版からこの日数を空けると、一度に読む行が増えて、メモリ 2GB を超えるおそれがある
SEED_COMMAND = 'python3 -I scripts/rikurozi_night/seed.py --db <Mac の ops.db> --replace'


class Failed(Exception):
    """段の名前を持つ失敗。"""


def say(text):
    print(f'{datetime.datetime.now(JST):%H:%M:%S} {text}', flush=True)


def day(text):
    return datetime.date.fromisoformat(text)


def next_block(now):
    """HubSpot をたくさん読まない時間帯 (毎日 0:10〜1:30、平日 7:00〜9:30) の、次の始まり。中にいれば now。"""
    for add in range(8):
        d = now.date() + datetime.timedelta(days=add)
        blocks = [((0, 10), (1, 30))] + ([((7, 0), (9, 30))] if d.weekday() < 5 else [])
        for start, end in blocks:
            s, e = (datetime.datetime(d.year, d.month, d.day, *t, tzinfo=JST) for t in (start, end))
            if now < e:
                return max(now, s)
    raise AssertionError


def heartbeat(name):
    """動いたことを HR_HR の見張りへ送る。届かなくなると、朝の知らせでオーナーだけに「止まっている」と出る。"""
    url, token = (os.environ.get(f'RIKUROZI_NIGHT_HEARTBEAT_{k}', '').strip() for k in ('URL', 'TOKEN'))
    if not url or not token:
        return say('heartbeat skipped (設定が無い。止まっても知らせは出ない)')
    body = json.dumps({'name': name, 'at': datetime.datetime.now(JST).isoformat(timespec='seconds')}).encode()
    for left in (2, 1, 0):
        try:
            req = urllib.request.Request(url, data=body, method='POST',
                                         headers={'Content-Type': 'application/json', 'X-Api-Token': token})
            urllib.request.urlopen(req, timeout=30).close()
            return say(f'heartbeat ok name={name}')
        except (OSError, ValueError, http.client.HTTPException) as e:  # 文には URL や鍵が入りうるので、型だけを出す
            reason = getattr(e, 'code', type(e).__name__)
            if left:
                time.sleep(5)
    say(f'heartbeat failed name={name} reason={reason}')


def month_cost(runs):
    """直近の日の平均が 31 日続いたときの、月の費用 (ドル) の上の見込み。runs = [日, 分, 送った量]。
    全体を送る日と変わった分だけの日があるので、1 回でなく平均で見る。
    cron は 1 分 0.00058 ドル (最低 1 ドル)、送る量は込みの分を全部使い切っているとして 1GB 0.15 ドル。"""
    days = len({r[0] for r in runs})
    return (max(1.0, sum(r[1] for r in runs) / days * 31 * 0.00058)
            + sum(r[2] for r in runs) / days / 1e9 * 31 * 0.15)


class Night:
    def __init__(self, work, until, handoff):
        self.work, self.until, self.handoff = work, until, handoff
        self.db = os.path.join(work, 'ops.db')
        self.run = os.path.join(work, 'run')
        self.ops = os.environ.get('RIKUROZI_OPS_BIN', '/app/rikurozi_ops')
        self.steps, self.warnings = [], []
        # 子には、要る鍵だけを渡す
        self.base = {k: os.environ[k] for k in ('PATH', 'GLIBC_TUNABLES') if k in os.environ}
        self.base.update(LANG='C.UTF-8', TMPDIR=work, SQLITE_TMPDIR=work)
        self.readers = []
        os.mkdir(self.run)

    def path(self, *parts):
        return os.path.join(self.run, *parts)

    def mark(self, step, status='ok', note=''):
        self.steps.append([step, status, datetime.datetime.now(JST).strftime('%Y-%m-%dT%H:%M:%S%z'), note])

    def warn(self, step):
        self.warnings.append(step)
        self.mark(step, 'warn', '警告。数は続けた')
        say(f'step={step} warn (数は続ける)')

    def step(self, name, *args, warn_only=False):
        """rikurozi_ops の 1 段。

        取り込みは 1 行ごとに確定するので、平日は 16 万回ほどディスクの書き終わりを待つ。ここの DB は使い捨ての写しで、
        機械が落ちたら丸ごと捨てて前の版からやり直すので、待たない (libeatmydata が fsync を素通しする)。"""
        t = time.monotonic()
        env = self.base | ({'LD_PRELOAD': 'libeatmydata.so'} if sys.platform == 'linux' else {})
        ok = subprocess.run([self.ops, *args], env=env, stdin=subprocess.DEVNULL).returncode == 0
        if ok:
            self.mark(name)
            say(f'step={name} ok {time.monotonic() - t:.0f}s')
        elif warn_only:
            self.warn(name)
        else:
            raise Failed(name)
        return ok

    def ask(self, sql):
        db = sqlite3.connect(f'file:{self.db}?mode=ro', uri=True)
        try:
            return db.execute(sql).fetchall()
        finally:
            db.close()

    # --- DB を下ろす・軽くする ---

    def restore(self, r2, box, versions):
        """新しい版から順に試し、確かめの通った最初の版と、その DB のページの控えを返す。"""
        for v in versions:
            need = max(x['bytes'] for x in v['parts']) + v['db_bytes'] * 1.3 + 2 * GIB
            if shutil.disk_usage(self.work).free < need:
                raise Failed('disk')
            packed = os.path.join(self.work, 'prev.zst.age')
            try:
                for i, part in enumerate(v['parts']):  # 全体を 1 つ、そのあと変わった分を順に重ねる
                    if r2.get_file(part['key'], packed) != (part['bytes'], part['sha256']):
                        raise store.StoreError('下ろした物が違います')
                    if i:
                        box.apply_changes(packed, self.db)
                    else:
                        with open(self.db, 'wb') as f:
                            box.unpack(packed, f)
                os.truncate(self.db, v['db_bytes'])
                sha, pages = store.scan(self.db)
                if sha != v['db_sha256']:
                    raise store.StoreError('ほどいた DB が違います')
                say(f'step=restore ok until={v["until"]} db_gib={v["db_bytes"] / GIB:.2f} parts={len(v["parts"])}')
                return v, pages
            except store.StoreError as e:
                say(f'step=restore bad until={v["until"]} reason={e}')
                self.warnings.append('restore_older')
            finally:
                if os.path.exists(packed):
                    os.remove(packed)
        raise Failed('restore')

    # --- 読む ---

    def start_reader(self, name, script, out, source, table):
        row = self.ask(f"SELECT MAX(until) FROM {table} WHERE source = '{source}'")
        if not row[0][0]:
            return False
        since = (day(row[0][0]) - datetime.timedelta(days=1)).isoformat()
        if since > self.until:
            raise Failed('ledger')
        say(f'period {source}={since}..{self.until}')
        env = self.base | {k: os.environ[k] for k in READ_ENV}
        self.readers.append((name, subprocess.Popen(
            [sys.executable, '-I', os.path.join(HERE, 'export', script), out, self.path('state', name), since,
             self.until], env=env, stdin=subprocess.DEVNULL)))
        return True

    def wait_readers(self, names, deadline):
        """読み終わりを待つ。読まない時間帯に入ったら止める。できなかった名前を返す。"""
        bad = []
        for name, p in self.readers:
            if name not in names:
                continue
            try:
                left = (deadline - datetime.datetime.now(JST)).total_seconds()
                if p.wait(timeout=max(left, 0)) != 0:
                    bad.append(name)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait()
                say(f'step={name} stopped (HubSpot を読まない時間帯)')
                bad.append(name)
        return bad

    def stop_readers(self):
        for _, p in self.readers:
            if p.poll() is None:
                p.kill()
            p.wait()

    def read(self, deadline):
        """HubSpot・Zoom を読む。録画と案内は、失敗しても数は続ける。読めた録画・案内の有無を返す。"""
        t = time.monotonic()
        h, m = self.path('handoff'), self.path('meetings')
        if self.handoff:
            shutil.copytree(self.handoff, h)
            return False
        os.makedirs(self.path('state'))
        for name, source in (('hubspot', 'hubspot'), ('zoom', 'zoom_phone')):
            script = {'hubspot': 'export_hs.py', 'zoom': 'export_zoom.py'}[name]
            if not self.start_reader(name, script, os.path.join(h, name), source, 'ops_handoff_imports'):
                raise Failed('ledger')
        ledger = 'ops_meeting_handoff_imports'
        meetings = (self.start_reader('recordings', 'export_recordings.py', os.path.join(m, 'zoom_meetings'),
                                      'zoom_meeting', ledger)
                    and self.start_reader('invitations', 'export_invitations.py',
                                          os.path.join(m, 'hubspot_invitations'), 'hubspot_invitation', ledger))
        bad = self.wait_readers(('hubspot', 'zoom'), deadline)
        if bad:
            raise Failed(','.join(f'{b}_export' for b in bad))
        self.mark('export_handoff')
        say(f'step=export_handoff ok {time.monotonic() - t:.0f}s')
        if self.wait_readers(('recordings', 'invitations'), deadline) or not meetings:
            self.warn('meetings_export')
            return False
        self.mark('meetings_export')
        return True

    # --- 数を作る ---

    def holidays(self):
        """祝日に会社の休み (MM-DD) を足した暦。"""
        with open(os.path.join(HERE, 'holidays.csv'), encoding='utf-8') as f:
            days = {r['day']: r['note'] for r in csv.DictReader(f)}
        year = int(self.until[:4])
        for md in filter(None, (x.strip() for x in os.environ['RIKUROZI_NIGHT_COMPANY_HOLIDAYS'].split(','))):
            for y in (year - 1, year, year + 1):
                days.setdefault(datetime.date.fromisoformat(f'{y}-{md}').isoformat(), '会社の休み')
        out = self.path('holidays.csv')
        with open(out, 'w', encoding='utf-8', newline='') as f:
            w = csv.writer(f, lineterminator='\n')
            w.writerow(['day', 'note'])
            w.writerows(sorted(days.items()))
        self.mark('holidays')
        return out

    def run_status(self, previous):
        """見張りに渡す、この回の段ごとの成否と前の回の結果 (Mac の run.sh と同じ形)。"""
        rows = list(self.steps)
        last = previous['until']
        note = f'{last} の回の警告 {" ".join(previous["warnings"])}' if previous['warnings'] else ''
        rows.append(['previous_run', 'warn' if note else 'ok', f'{last}T23:59:59+0900', note])
        gap = (day(self.until) - day(last)).days - 1
        if gap > 0:
            rows.append(['missing_run', 'failed', f'{self.until}T00:00:00+0900', f'{last} の次の {gap} 日分の実行の記録がない'])
        out = self.path('run_status.csv')
        with open(out, 'w', encoding='utf-8', newline='') as f:
            w = csv.writer(f, lineterminator='\n')
            w.writerow(['job', 'status', 'finished_at', 'note'])
            w.writerows(rows)
        return out

    def make(self, meetings, previous):
        h, db, e = self.path('handoff'), ('--db', self.db), self.path('export')
        self.step('run_daily', 'run-daily', *db, '--hubspot', f'{h}/hubspot', '--zoom', f'{h}/zoom',
                  '--work-dir', self.path('work'), '--org-provisional', '--holidays', self.holidays(),
                  '--stages', f'{h}/hubspot/hubspot_stages.csv')
        month, at = ('--month', self.until[:7]), ('--as-of', self.until)
        if (meetings
                and self.step('meetings_import', 'meetings-import', *db, '--recordings', self.path('meetings/zoom_meetings'),
                              '--invitations', self.path('meetings/hubspot_invitations'), warn_only=True)
                and self.step('link_recordings', 'link-recordings', *db, warn_only=True)):
            self.step('export_links', 'export-links', *db, *month, '--out-dir', self.path('links'), warn_only=True)
        self.mark('feedback_import', 'ok', 'シートを読まないので、前の記録のまま')
        for name, args in (('summary', (*month, *at)), ('calls-check', (*month, *at)), ('stale', at), ('cs', at),
                           ('quality', (*month, *at)), ('pace', (*month, *at))):
            under = name.replace('-', '_')
            self.step(f'export_{under}', f'export-{name}', *db, *args, '--out-dir', f'{e}/{under}')
        if not self.step('export_watch', 'export-watch', *db, *at, '--out-dir', f'{e}/watch',
                         '--run-status', self.run_status(previous), warn_only=True):
            shutil.rmtree(f'{e}/watch', ignore_errors=True)
        self.step('export_views', 'export-views', '--in-dir', e, *at, '--out-dir', self.path('views'), *db)

    # --- 置く ---

    def pack_numbers(self, box):
        """その日に作った数を、比べる用に包む。"""
        tar, packed = (os.path.join(self.work, n) for n in ('numbers.tar', 'numbers.tar.zst.age'))
        subprocess.run(['tar', '-C', self.run, '-cf', tar, 'export', 'views'], check=True)
        _, sha = box.pack(tar, packed)
        os.remove(tar)
        return packed, sha

    def put_numbers(self, r2, packed, sha):
        """DB を切り替えた後に置く (切り替わらなかった回の数を、比べる側に「できた」と数えさせない)。"""
        stamp = datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%dT%H%M%SZ')
        r2.put_file(f'numbers/{self.until}-{stamp}.tar.zst.age', packed, sha)
        os.remove(packed)
        say('step=numbers ok')


def settings(handoff):
    need = NEED_ENV if handoff else NEED_ENV + READ_ENV
    missing = [k for k in need if not os.environ.get(k, '').strip()]
    if missing:
        say(f'RESULT failed step=settings missing={",".join(missing)}')
        return False
    if os.environ.get('RIKUROZI_NIGHT_PASTE', '').strip() not in ('', '0'):
        say('RESULT failed step=settings (シートに書く所はまだ入っていない。RIKUROZI_NIGHT_PASTE を外す)')
        return False
    return True


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--until', help='作る日 (YYYY-MM-DD)。省くと昨日 (日本時間)')
    p.add_argument('--redo', action='store_true', help='もう作った日を、その前の版から作り直す')
    p.add_argument('--work', default='/work', help='一時フォルダを作る場所')
    p.add_argument('--handoff', help='読む代わりに使う、読み終えた物の場所 (手元の確かめ用)')
    p.add_argument('--time-limit', type=int, default=7200, help='全体の時間の上限 (秒)')
    a = p.parse_args()
    os.umask(0o077)
    now = datetime.datetime.now(JST)
    until = day(a.until).isoformat() if a.until else (now.date() - datetime.timedelta(days=1)).isoformat()
    if not settings(a.handoff):
        return 2
    deadline = next_block(now)
    if not a.handoff and deadline - now < datetime.timedelta(minutes=40):
        say(f'RESULT skipped step=window (HubSpot を読まない時間帯に近い。次の始まり {deadline:%H:%M})')
        return 3

    def stop(signum, _frame):
        signal.alarm(0)
        raise Failed(f'stopped_{signal.Signals(signum).name}')
    for s in (signal.SIGALRM, signal.SIGTERM, signal.SIGINT):
        signal.signal(s, stop)
    signal.alarm(a.time_limit)

    work = tempfile.mkdtemp(prefix='rikurozi-night-', dir=a.work)
    night = None
    try:
        r2 = store.R2(os.environ)
        box = store.Box(work, secret=os.environ['RIKUROZI_NIGHT_AGE_KEY'])
        current = r2.current()
        if not current:
            raise Failed('no_seed')
        versions = current['versions']
        if versions[0]['until'] >= until and not a.redo:
            say(f'RESULT ok until={until} (もう済んでいる)')
            heartbeat(HEARTBEAT)
            heartbeat(SEED_HEARTBEAT)
            return 0
        versions = [v for v in versions if v['until'] < until]
        say(f'start until={until} versions={len(versions)}')
        night = Night(work, until, a.handoff)
        previous, pages = night.restore(r2, box, versions)
        versions = versions[versions.index(previous):]  # 使えなかった新しい版は残さない
        # 機械ごと止まると終わりのログは残らないので、読む前に出す
        gap = (day(until) - day(previous['until'])).days
        say(f'gap days={gap} previous={previous["until"]}')
        if gap >= SEED_DAYS - 1:
            when = 'メモリ 2GB を超えるおそれがある。この回が落ちたら' if gap >= SEED_DAYS else 'この回も落ちたら、次の回の前に'
            say(f'gap warn ({when} Mac の DB を置き直す: {SEED_COMMAND})')
        store.trim(night.db, say)
        meetings = night.read(deadline)
        night.make(meetings, previous)
        store.trim(night.db, say)
        if night.ask('PRAGMA quick_check') != [('ok',)]:
            raise Failed('quick_check')
        used = sum(e.stat().st_size for d, _, _ in os.walk(work) for e in os.scandir(d) if e.is_file())
        # Linux の ru_maxrss は KiB。一番メモリを使った子 1 つの最大
        peak = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss / 1024
        say(f'size work_gib={used / GIB:.2f} child_peak_mib={peak:.0f}')
        numbers = night.pack_numbers(box)
        current = store.publish(r2, box, night.db, until, work, versions, (previous, pages), night.warnings,
                                current.get('runs', []), lambda: (time.monotonic() - T0) / 60,
                                os.path.getsize(numbers[0]), say)
        say(f'step=publish ok versions={len(current["versions"])}')
        night.put_numbers(r2, *numbers)
        try:
            say(f'step=prune removed={store.prune(r2, current["versions"])}')
        except store.StoreError as e:
            say(f'step=prune warn reason={e}')
        minutes = (time.monotonic() - T0) / 60
        month = month_cost(current['runs'])
        say(f'cost minutes={minutes:.0f} sent_mb={r2.sent / 1e6:.0f} month_usd_max={month:.2f} '
            f'limit={COST_LIMIT} over={"yes" if month > COST_LIMIT else "no"}')
        say(f'RESULT ok until={until} warnings={",".join(night.warnings) or "none"} elapsed={minutes * 60:.0f}s')
        heartbeat(HEARTBEAT)
        heartbeat(SEED_HEARTBEAT)
        if month <= COST_LIMIT:
            heartbeat(COST_HEARTBEAT)
        return 0
    except Failed as e:
        say(f'RESULT failed step={e} until={until}')
    except store.StoreError as e:
        say(f'RESULT failed step=store until={until} reason={e}')
    except Exception as e:  # noqa: BLE001  中身を出さないよう、型と行だけを残す
        tb = e.__traceback__
        while tb.tb_next:
            tb = tb.tb_next
        say(f'RESULT failed step=unexpected until={until} reason={type(e).__name__} '
            f'at={os.path.basename(tb.tb_frame.f_code.co_filename)}:{tb.tb_lineno}')
    finally:
        signal.alarm(0)
        if night:
            night.stop_readers()
        shutil.rmtree(work, ignore_errors=True)
    return 1


if __name__ == '__main__':
    sys.exit(main())
