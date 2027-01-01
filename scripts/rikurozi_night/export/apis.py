"""HubSpot・Zoom を読むだけの小さな道具（毎朝の写し用）。

- 鍵は環境変数から読む。値は表示しない・ログに出さない。
- 失敗の文には HTTP の番号と API の種類だけを入れ、応答の本文は入れない（ID・名前が入りうるため）。
- 書き込みの API は呼ばない（GET と、検索・batch read の POST だけ）。
"""
import base64
import http.client
import json
import os
import re
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

NET_ERRORS = (urllib.error.URLError, TimeoutError, OSError, http.client.HTTPException)

# HubSpot の読み取りで許す POST（検索と batch read だけ）。
_HS_POST_OK = ('/search', '/batch/read')


class ApiError(RuntimeError):
    def __init__(self, text, http='?', zoom_code='?'):
        super().__init__(text)
        self.http = str(http)
        self.zoom_code = str(zoom_code)


class HubSpot:
    GAP = {'search': 1.0, 'other': 0.34}

    def __init__(self):
        self.token = os.environ['HUBSPOT_ACCESS_TOKEN']
        self.last = {'search': 0.0, 'other': 0.0}
        self.calls = {'search': 0, 'other': 0}

    def req(self, method, path, body=None, kind='other'):
        if method != 'GET' and not path.split('?')[0].endswith(_HS_POST_OK):
            raise ApiError('読み取り以外の呼び出しは許していません')
        for attempt in range(8):
            w = self.last[kind] + self.GAP[kind] - time.time()
            if w > 0:
                time.sleep(w)
            self.last[kind] = time.time()
            data = json.dumps(body).encode() if body is not None else None
            r = urllib.request.Request('https://api.hubapi.com' + path, data=data, method=method)
            r.add_header('Authorization', 'Bearer ' + self.token)
            if data is not None:
                r.add_header('Content-Type', 'application/json')
            self.calls[kind] += 1
            try:
                with urllib.request.urlopen(r, timeout=60) as resp:
                    return json.load(resp)
            except urllib.error.HTTPError as e:
                if e.code == 429 or e.code >= 500:
                    ra = e.headers.get('Retry-After')
                    try:
                        ra = float(ra) if ra else 0
                    except ValueError:
                        ra = 0
                    time.sleep(max(ra, 2 * (attempt + 1)))
                    continue
                raise ApiError(f'HubSpot HTTP {e.code}（{kind}）') from None
            except NET_ERRORS:
                time.sleep(3 * (attempt + 1))
                continue
        raise ApiError(f'HubSpot 再試行の上限（{kind}）')


class Zoom:
    def __init__(self, gap=0.5):
        self.gap = gap
        self.lock = threading.Lock()  # 録画の参加者は 4 本並べて読む。間隔は全体で守る
        self.tok = None
        self.until = 0
        self.last = 0.0
        self.calls = 0

    def _token(self):
        if time.time() < self.until:
            return self.tok
        q = urllib.parse.urlencode({'grant_type': 'account_credentials', 'account_id': os.environ['ZOOM_ACCOUNT_ID']})
        r = urllib.request.Request('https://zoom.us/oauth/token?' + q, method='POST')
        basic = base64.b64encode((os.environ['ZOOM_CLIENT_ID'] + ':' + os.environ['ZOOM_CLIENT_SECRET']).encode()).decode()
        r.add_header('Authorization', 'Basic ' + basic)
        for attempt in range(5):
            try:
                v = json.load(urllib.request.urlopen(r, timeout=60))
                break
            except urllib.error.HTTPError as e:
                raise ApiError(f'Zoom のトークンを取れません HTTP {e.code}') from None
            except NET_ERRORS:
                time.sleep(3 * (attempt + 1))
        else:
            raise ApiError('Zoom のトークンを取れません（通信）')
        self.tok = v['access_token']
        self.until = time.time() + v.get('expires_in', 3600) - 300
        return self.tok

    def get(self, path, params):
        for attempt in range(8):
            with self.lock:
                w = self.last + self.gap - time.time()
                if w > 0:
                    time.sleep(w)
                self.last = time.time()
                token = self._token()
                self.calls += 1
            r = urllib.request.Request('https://api.zoom.us/v2' + path + '?' + urllib.parse.urlencode(params))
            r.add_header('Authorization', 'Bearer ' + token)
            try:
                with urllib.request.urlopen(r, timeout=60) as resp:
                    return json.load(resp)
            except urllib.error.HTTPError as e:
                if e.code == 401:
                    self.until = 0
                    continue
                if e.code == 429 or e.code >= 500:
                    ra = e.headers.get('Retry-After')
                    time.sleep(max(float(ra) if ra and ra.isdigit() else 0, 5 * (attempt + 1)))
                    continue
                # 本文からは Zoom の番号だけを取る。場所は種類だけ (ID を出さない)
                code = re.search(r'"code":\s*(\d+)', e.read()[:200].decode('utf-8', 'replace'))
                raise ApiError(f'Zoom HTTP {e.code}（{path.split("/")[1]}）', e.code,
                               code.group(1) if code else '?') from None
            except NET_ERRORS:
                time.sleep(3 * (attempt + 1))
        raise ApiError(f'Zoom 再試行の上限（{path.split("/")[1]}）')
