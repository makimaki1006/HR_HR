"""日本郵便の郵便番号データ (utf_ken_all.csv) から、転載案の郵便番号の候補に使う表を作る。

使い方: python3 -I scripts/build_postcodes.py utf_ken_all.csv src/job_gen/transfer/postcodes.tsv.gz
データ: https://www.post.japanpost.jp/service/search/zipcode/download/utf-zip.html
（日本郵便は郵便番号データの著作権を主張せず、自由に配布してよいとしている）
行の形: 「#都道府県<TAB>市区町村」の下に「町域<TAB>郵便番号」。
番号が 1 つに決まらない町域は番号を空にし、専用の番号を持つビルは「!ビル名」と書く。
"""
import csv, gzip, re, sys, unicodedata
from collections import defaultdict


def norm(text):
    return unicodedata.normalize("NFKC", text).replace("ヶ", "ケ").replace(" ", "")


def blocks(note):
    """「1~19丁目」「1、3~5丁目」を丁目の並びにする。ほかの書き方は None。"""
    m = re.fullmatch(r"([\d、~]+)丁目", note)
    if not m:
        return None
    out = []
    for part in m[1].split("、"):
        lo, _, hi = part.partition("~")
        if not lo.isdigit() or (hi and not hi.isdigit()):
            return None
        out += range(int(lo), int(hi or lo) + 1)
    return out


cities = defaultdict(lambda: (defaultdict(set), set()))
for r in csv.reader(open(sys.argv[1], encoding="utf-8-sig")):
    code, (pref, city, town) = r[2], map(norm, r[6:9])
    towns, buildings = cities[pref, city]
    base, _, note = town.partition("(")
    note = note.replace("〜", "~").rstrip(")")
    if "以下に掲載がない場合" in town or "の次に" in town:
        continue
    if re.search(r"\d+階|階層不明", note):
        buildings.add(base.split("(")[0])
        continue
    if "次のビルを除く" in note or not note:
        towns[base].add(code)
        continue
    numbers = blocks(note)
    for n in numbers or []:
        towns[f"{base}{n}丁目"].add(code)
    towns[base].add(code)

lines = []
for (pref, city), (towns, buildings) in sorted(cities.items()):
    lines.append(f"#{pref}\t{city}")
    for town, codes in sorted(towns.items()):
        lines.append(f"{town}\t{next(iter(codes)) if len(codes) == 1 else ''}")
    for name in sorted(buildings):
        # 「西新宿新宿野村ビル」のように町域に続けて書いてあるので、町域を除いた名前にする。
        head = max((t for t in towns if name.startswith(t) and t != name), key=len, default="")
        lines.append(f"!{name[len(head):]}")
with gzip.GzipFile(sys.argv[2], "wb", 9, mtime=0) as f:
    f.write("\n".join(lines).encode())
print(len(lines), "行")
