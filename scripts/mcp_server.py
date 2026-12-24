# -*- coding: utf-8 -*-
"""SalesNow × ハローワーク MCP Server (2026-12-24 に終了)

このサーバーはダッシュボードの /api/v1/companies (ログイン無しで SalesNow の会社データを返す口) を
呼んでいたが、その口は 2026-12-24 に止めた。SalesNow のデータはもう更新しておらず使わない。
/api/v1 は今はどの口も 410 と「この口は終わりました」だけを返す。

Claude Desktop などの設定 (claude_desktop_config.json の mcpServers) にこのファイルが残っていれば、
その項目を外してください。起動しても理由を出してすぐ終わります。
元の中身は git の履歴にあります (2026-12-24 より前のコミット)。
"""
import sys

MESSAGE = (
    "salesnow-hellowork MCP サーバーは 2026-12-24 に終了しました。"
    "ダッシュボードの /api/v1/companies を止めたためです (SalesNow のデータはもう使いません)。"
    "Claude Desktop などの設定からこのサーバーを外してください。"
)


def main() -> int:
    print(MESSAGE, file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
