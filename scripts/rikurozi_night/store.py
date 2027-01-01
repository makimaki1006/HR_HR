"""毎朝の数の DB を、暗号化して Cloudflare R2 に置く・下ろす・切り替える (docs/rikurozi_ops/night-cron.md)。

置き場の中:
  current.json                        いまの版の目印。版は新しい順に 3 つまで。秘密も顧客の情報も入れない
  db/<日>-<時刻>.zst.age              DB (zstd で圧縮し、age で暗号化)
  numbers/<日>-<時刻>.tar.zst.age     その日に作った数 (Mac の分と比べる用)

新しい版は別の名前で置き、下ろし直して中身が同じと確かめてから、最後に current.json を書き換える。
途中で落ちても、current.json は前の版を指したまま残る。鍵・接続先・中身は、ログにも失敗の文にも出さない。
"""
import datetime
import hashlib
import hmac
import http.client
import json
import os
import re
import sqlite3
import subprocess
import time
import urllib.parse
import xml.etree.ElementTree as ET

CHUNK = 1 << 22
KEEP = 3
CURRENT = 'current.json'
EMPTY = hashlib.sha256(b'').hexdigest()
# 窓を広げる (--long) と、-3 より 1 割あまり小さくなる。戻すときも同じ窓が要る
ZSTD = ['zstd', '-q', '-6', '--long=27', '-c']
UNZSTD = ['zstd', '-q', '-d', '--long=27', '-c']
R2_ENV = ('RIKUROZI_NIGHT_R2_ENDPOINT', 'RIKUROZI_NIGHT_R2_BUCKET', 'RIKUROZI_NIGHT_R2_ACCESS_KEY_ID',
          'RIKUROZI_NIGHT_R2_SECRET_ACCESS_KEY')


class StoreError(RuntimeError):
    pass


class NotFound(StoreError):
    pass


class R2:
    """S3 の形の読み書き (AWS Signature V4)。本文の SHA-256 も署名に入れるので、途中で壊れた物は受け取られない。"""

    def __init__(self, env):
        endpoint, self.bucket, self.key_id, self.secret = (env[k].strip() for k in R2_ENV)
        for name in R2_ENV:
            if not re.fullmatch(r'[!-~]+', env[name].strip()):
                raise StoreError(f'{name} に使えない字が入っています')
        u = urllib.parse.urlsplit(endpoint)
        if u.path.strip('/') or not u.hostname:
            raise StoreError('接続先は https://<アカウント>.r2.cloudflarestorage.com の形で入れてください')
        if u.scheme != 'https' and u.hostname not in ('localhost', '127.0.0.1', 'host.docker.internal'):
            raise StoreError('接続先は https だけです')
        self.scheme, self.host = u.scheme, u.netloc
        self.sent = 0

    def _request(self, method, key, query, body, length, digest):
        path = '/' + self.bucket + ('/' + key if key else '')
        now = datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%dT%H%M%SZ')
        q = '&'.join(f'{urllib.parse.quote(k, safe="")}={urllib.parse.quote(v, safe="")}'
                     for k, v in sorted(query.items()))
        names = 'host;x-amz-content-sha256;x-amz-date'
        canonical = '\n'.join([method, urllib.parse.quote(path), q, f'host:{self.host}',
                               f'x-amz-content-sha256:{digest}', f'x-amz-date:{now}', '', names, digest])
        scope = f'{now[:8]}/auto/s3/aws4_request'
        text = '\n'.join(['AWS4-HMAC-SHA256', now, scope, hashlib.sha256(canonical.encode()).hexdigest()])
        k = ('AWS4' + self.secret).encode()
        for part in (now[:8], 'auto', 's3', 'aws4_request', text):
            k = hmac.new(k, part.encode(), hashlib.sha256).digest()
        kind = http.client.HTTPSConnection if self.scheme == 'https' else http.client.HTTPConnection
        conn = kind(self.host, timeout=120)
        headers = {'x-amz-content-sha256': digest, 'x-amz-date': now, 'Authorization':
                   f'AWS4-HMAC-SHA256 Credential={self.key_id}/{scope}, SignedHeaders={names}, Signature={k.hex()}'}
        if body is not None:
            headers['Content-Length'] = str(length)
        self.sent += length  # 途中で切れた分も、送った量に数える
        try:
            conn.request(method, path + ('?' + q if q else ''), body=body, headers=headers)
            return conn, conn.getresponse()
        except BaseException:
            conn.close()
            raise

    def call(self, method, key='', query=None, path=None, data=None, digest=None, sink=None):
        """1 回の呼び出し。一時的な失敗は 4 回まで。sink を渡すと本文を流し込み、始める前に sink(None) を呼ぶ。"""
        what = f'{method} {key.split("/")[0] or "list"}'
        for attempt in range(4):
            if attempt:
                time.sleep(5 * 3 ** (attempt - 1))
            body = open(path, 'rb') if path else data
            length = os.path.getsize(path) if path else len(data or b'')
            try:
                conn, resp = self._request(method, key, query or {}, body, length,
                                           digest or hashlib.sha256(data or b'').hexdigest())
                try:
                    if resp.status == 404:
                        raise NotFound(f'R2 に無い: {what}')
                    if resp.status >= 300:
                        if resp.status in (408, 429) or resp.status >= 500:
                            continue
                        raise StoreError(f'R2 HTTP {resp.status} ({what})')
                    if sink is None:
                        return resp.read()
                    sink(None)
                    got = 0
                    while block := resp.read(CHUNK):
                        got += len(block)
                        sink(block)
                    if got != int(resp.headers.get('Content-Length') or got):
                        continue
                    return got
                finally:
                    conn.close()
            except (OSError, http.client.HTTPException):
                continue
            finally:
                if path:
                    body.close()
        raise StoreError(f'R2 再試行の上限 ({what})')

    def put_file(self, key, path, digest):
        self.call('PUT', key, path=path, digest=digest)

    def get_file(self, key, path):
        """下ろして、大きさと SHA-256 を返す。"""
        state = {}

        def sink(block):
            if block is None:
                f.seek(0)
                f.truncate()
                state.update(hash=hashlib.sha256(), size=0)
                return
            f.write(block)
            state['hash'].update(block)
            state['size'] += len(block)
        with open(path, 'wb') as f:
            self.call('GET', key, sink=sink)
        return state['size'], state['hash'].hexdigest()

    def keys(self, prefix):
        out, token = [], None
        while True:
            q = {'list-type': '2', 'prefix': prefix}
            if token:
                q['continuation-token'] = token
            root = ET.fromstring(self.call('GET', query=q))
            tag = root.tag[:root.tag.index('}') + 1] if '}' in root.tag else ''
            out += [c.findtext(tag + 'Key') for c in root.iter(tag + 'Contents')]
            token = root.findtext(tag + 'NextContinuationToken')
            if not token:
                return out

    def current(self):
        """いまの目印。まだ無ければ None。"""
        try:
            d = json.loads(self.call('GET', CURRENT))
        except NotFound:
            return None
        if d.get('format') != 1 or not d.get('versions'):
            raise StoreError('current.json の形が違います')
        return d


def trim(path, say=print):
    """使わない控え (ops_raw_links。書くだけで、どこからも読まない) を空にする。空きが大きければ詰め直す。"""
    db = sqlite3.connect(path, isolation_level=None)
    db.execute('DELETE FROM ops_raw_links')
    free, page = (db.execute(f'PRAGMA {p}').fetchone()[0] for p in ('freelist_count', 'page_size'))
    small = path + '.small' if free * page > 2**29 else None
    if small:
        db.execute('VACUUM INTO ?', (small,))
    db.close()
    if small:
        os.replace(small, path)
        say(f'step=compact ok db_gib={os.path.getsize(path) / 2**30:.2f}')


def file_sha256(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        while block := f.read(CHUNK):
            h.update(block)
    return h.hexdigest()


def run_pipe(commands, out, first_input=None):
    """コマンドをつないで流し、最後の出力を out (書けるファイルか、かたまりを受け取る関数) に渡す。
    first_input はかたまりを順に出す物で、先頭のコマンドに流し込む。"""
    procs = []
    sink = callable(out)
    try:
        for i, c in enumerate(commands):
            stdin = procs[-1].stdout if procs else (subprocess.PIPE if first_input else subprocess.DEVNULL)
            stdout = subprocess.PIPE if sink or i < len(commands) - 1 else out
            procs.append(subprocess.Popen(c, stdin=stdin, stdout=stdout, stderr=subprocess.DEVNULL))
            if len(procs) > 1:
                procs[-2].stdout.close()
        if first_input:
            try:
                for block in first_input:
                    procs[0].stdin.write(block)
                procs[0].stdin.close()
            except BrokenPipeError:
                pass
        if sink:
            while block := procs[-1].stdout.read(CHUNK):
                out(block)
        failed = [p.args[0] for p in procs if p.wait() != 0]
    finally:
        for p in procs:
            if p.poll() is None:
                p.kill()
                p.wait()
    if failed:
        raise StoreError(f'失敗した道具: {",".join(failed)}')


class Box:
    """age の鍵。開ける鍵は作業の場所のファイルに置き (ほかの人は読めない)、コマンドの引数には出さない。"""

    def __init__(self, work, secret=None, public=None):
        self.identity = None
        self.public = public
        if secret:
            self.identity = os.path.join(work, 'age.key')
            with os.fdopen(os.open(self.identity, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), 'w') as f:
                f.write(secret.strip() + '\n')
            p = subprocess.run(['age-keygen', '-y', self.identity], capture_output=True, text=True)
            if p.returncode != 0:
                raise StoreError('RIKUROZI_NIGHT_AGE_KEY の形が違います')
            self.public = p.stdout.strip()

    def pack(self, path, dest):
        """圧縮して暗号化する。元と、できた物の SHA-256 を返す。"""
        h = hashlib.sha256()

        def blocks():
            with open(path, 'rb') as f:
                while block := f.read(CHUNK):
                    h.update(block)
                    yield block
        with open(dest, 'wb') as out:
            run_pipe([ZSTD, ['age', '-r', self.public]], out, first_input=blocks())
        return h.hexdigest(), file_sha256(dest)

    def unpack(self, path, out):
        run_pipe([['age', '-d', '-i', self.identity, path], UNZSTD], out)


def publish(r2, box, db, until, work, previous, warnings=(), say=print):
    """DB を新しい版として置き、下ろし直して同じと確かめてから current.json を切り替える。"""
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%dT%H%M%SZ')
    key = f'db/{until}-{stamp}.zst.age'
    packed = os.path.join(work, 'new.zst.age')
    plain_sha, packed_sha = box.pack(db, packed)
    size = os.path.getsize(packed)
    say(f'packed db_gib={os.path.getsize(db) / 2**30:.2f} packed_mib={size / 2**20:.0f}')
    r2.put_file(key, packed, packed_sha)
    os.remove(packed)
    # 置いた物を下ろし直し、ほどいて、元の DB と同じかを見る
    back = os.path.join(work, 'back.zst.age')
    got = r2.get_file(key, back)
    if got != (size, packed_sha):
        raise StoreError('置いた物が、送った物と違います')
    if box.identity:
        h = hashlib.sha256()
        box.unpack(back, h.update)
        if h.hexdigest() != plain_sha:
            raise StoreError('置いた物をほどくと、元の DB と違います')
    os.remove(back)
    version = {'until': until, 'key': key, 'bytes': size, 'sha256': packed_sha,
               'db_bytes': os.path.getsize(db), 'db_sha256': plain_sha, 'at': stamp, 'warnings': list(warnings)}
    # 同じ日を作り直したら、前に作った同じ日の版と入れ替える
    versions = ([version] + [v for v in previous if v['until'] < until])[:KEEP]
    r2.call('PUT', CURRENT, data=json.dumps({'format': 1, 'versions': versions}).encode())
    if (r2.current() or {}).get('versions') != versions:
        raise StoreError('切り替えを確かめられません')
    return versions


def prune(r2, versions, numbers_keep=14):
    """どの版からも指されていない DB と、古い数を消す。消した数を返す。"""
    keep = {v['key'] for v in versions}
    old = [k for k in r2.keys('db/') if k not in keep]
    old += sorted(r2.keys('numbers/'), reverse=True)[numbers_keep:]
    for k in old:
        r2.call('DELETE', k)
    return len(old)
