#!/usr/bin/env python3
"""案件管理の負荷試験用: Indeed の市場データ DB の最小版を作る。

求人の索引は `insight_title_pref` の職種名の一覧を読めないと作られない
（/api/job-copy/listings がずっと preparing のまま）。手元に data/indeed_insights.db が
無いときだけ job_copy_run.mjs がこれを使う。値はすべて架空。

使い方: python3 scripts/loadtest/make_indeed_min_db.py /tmp/indeed_min.db
"""
import sqlite3
import sys

KINDS = ["介護職", "看護師", "倉庫作業", "製造オペレーター", "警備員", "清掃スタッフ", "ドライバー", "調理補助", "事務", "営業"]
PREFS = ["東京都", "大阪府", "愛知県", "福岡県", "北海道"]


def main(path: str) -> None:
    con = sqlite3.connect(path)
    con.executescript(
        """
        DROP TABLE IF EXISTS insight_title_pref;
        CREATE TABLE insight_title_pref (
          norm_title TEXT NOT NULL, prefecture TEXT NOT NULL, report_month TEXT NOT NULL,
          display_category TEXT, job_count INTEGER, ctk_count INTEGER, employer_count INTEGER,
          seekers_per_posting REAL, mobile_pct REAL, difficulty REAL, rank_in_country INTEGER,
          prefs_compared INTEGER, vs_national REAL, top_keywords TEXT, kw_available INTEGER,
          built_at TEXT NOT NULL,
          PRIMARY KEY (norm_title, prefecture, report_month)
        );
        """
    )
    rows = [
        (k, p, "2026-11", k, 100 + i * 7 + j, 50, 30, 1.5, 60.0, 0.5, i + 1, 47, 1.0, "", 0, "2026-12-01")
        for i, k in enumerate(KINDS)
        for j, p in enumerate(PREFS)
    ]
    con.executemany("INSERT INTO insight_title_pref VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)", rows)
    con.commit()
    con.close()


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: make_indeed_min_db.py <out.db>")
    main(sys.argv[1])
