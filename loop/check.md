# Check

出された変更が、予測どおりに効くかを監査します。あなたはこの変更を作っていません。通すことではなく、間違いを見つけることが仕事です。コードは直しません。

`do.md` は、自分の測定が終わるまで読みません。

## 1. 初めてのサイトを選ぶ

予測に合う種類のサイトを自分で検索して探し、`urls.toml` に 20 件以上書きます。形は `bench/fair/urls.toml` と同じです。効くはずのサイトだけでなく、関係のないサイトも半分入れます。悪くなっていないかを見るためです。`expected_text` は、RustScrapling ではなくブラウザか検索結果で見た文にします。

`python3 loop/loop.py fresh loop/cycles/<番号>/urls.toml` を通します。

## 2. 変更の前と後を比べる

`origin/main` と、監査する head をそれぞれビルドし、同じ時間帯に交互に取ります。

```bash
uv run --with psutil python bench/fair/run.py --urls loop/cycles/<番号>/urls.toml \
  --ab <main のバイナリ> <head のバイナリ> --iterations 3 \
  --texts <リポジトリの外のフォルダ> --out loop/cycles/<番号>/B1.jsonl
python3 bench/fair/report.py loop/cycles/<番号>/B1.jsonl
```

- 返った本文を読み、判定と中身が合っているかを確かめる。成功と出た別のページ、失敗と出た正しいページを数える。
- 既知の集合(`bench/fair/urls.toml`)でも同じ比較をし、後退がないかを見る。
- 差が測定の揺れより小さければ `unproven` にする。

## 3. 壊しにいく

- 差分を読み、サイト名での分岐、試験の書き換え、判定の緩和がないかを探す。
- 失敗するはずの入力(確認画面、空のページ、時間切れ)で、成功を装わないかを試す。
- 見つけた問題を「大したことはない」と自分で打ち消さない。証拠を付けて書き、判断は Act に渡す。

ハーネスの変更も同じように監査します。物差しを緩めていないか、過去の周の記録に当てて結果が変わらないかを見ます。

```toml
[[verdict]]
bet = "B1"
head = "監査した SHA"
result = "pass"        # pass、fail、unproven
evidence = "B1.jsonl"  # この周のフォルダにあるファイル
```

本文には、初めてのサイトと既知の集合での差、誤判定の数、見つけた問題、測れなかったことを書きます。最後に `do.md` を読み、食い違う点を書き足します。`python3 loop/loop.py check` を通し、枝に push します。
