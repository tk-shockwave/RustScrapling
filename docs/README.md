# docs の案内

作業を始める前に [PRINCIPLES.md](PRINCIPLES.md)、[STATUS.md](STATUS.md) の順に読みます。設計や方針を変えるとき、所有者に判断を求めるときは、先に [DECISIONS.md](DECISIONS.md) と閉じた issue を主題で検索します。決まっていることを聞き直さないためです。

## 今の姿を書いた文書

`docs/` の直下と `docs/compat/` には、いま正しいことだけを書きます。コードや決定を変えたら、同じ PR で直します。

| 文書 | 内容 | 直すとき |
|---|---|---|
| [PRINCIPLES.md](PRINCIPLES.md) | 設計の原則と、所有者が決めたこと | 所有者の決定が変わったとき |
| [STATUS.md](STATUS.md) | リリース、構成、配備、測定の現在地 | リリース、配備、既定の構成を変えたとき |
| [DECISIONS.md](DECISIONS.md) | 決定の記録。後ろに追記する | 決定をしたとき |
| [README.ja.md](README.ja.md) | 日本語の利用ガイド | ルートの `README.md` を変えたとき |
| [COMPAT.md](COMPAT.md) | 本家 Scrapling との挙動の違い | 互換の挙動を変えたとき |
| [ROUTES.md](ROUTES.md) | どの機能がどの経路で効くか | 経路に機能を足したり外したりしたとき |
| [STEALTH.md](STEALTH.md) | 検出点ごとの対策 | 指紋に関わる変更をしたとき |
| [THREAT_MODEL.md](THREAT_MODEL.md) | 攻撃の経路と対策と試験 | 外部入力や通信の経路を変えたとき |
| [CRAWL_TEMPLATES.md](CRAWL_TEMPLATES.md) | `crawl` の TOML のひな形 | 仕様の項目を変えたとき |
| [GEOIP.md](GEOIP.md) | 地域と言語の合わせ方 | 指紋の地域の処理を変えたとき |
| [REPRODUCIBLE_BUILDS.md](REPRODUCIBLE_BUILDS.md) | 再現できるビルドの手順 | ビルドや導入の手順を変えたとき |
| [BENCHMARK_COMPARISON.md](BENCHMARK_COMPARISON.md) | `doctor --bench --compare` の判定の基準 | 判定を変えたとき |
| [compat/README.md](compat/README.md) | 本家 v0.5 との照合の一覧と作り方 | 照合の仕組みを変えたとき |

`docs/schema/` には、CLI の JSON 出力の形式を置きます。

## 記録

[archive/](archive/README.md) には、日付や版のついた報告、終わった計画、当時の測定結果を置きます。当時の事実なので書き換えません。いまの挙動の根拠には使いません。コードや決定の記録に出てくる「Plan 7.1」や `G-01` のような番号は、[archive/PLAN_V5.md](archive/PLAN_V5.md) と [archive/PLAN_GA_CONTRACT.md](archive/PLAN_GA_CONTRACT.md) のものです。

新しい測定の結果は `bench/results/public/` に置き、結論だけを DECISIONS.md と STATUS.md に書きます。

## 機械で確かめること

`python3 scripts/check_docs.py` は次の 4 つを調べ、CI でも動きます。

- 今の姿を書いた文書のリンクと、文中に書いたファイルの場所が実在すること。
- `docs/` の直下と `docs/compat/` の文書が、この案内か `compat/README.md` に載っていること。
- 文書に書いた `rustscrapling <コマンド>` が CLI にあること。
- [retired.toml](retired.toml) に載せた、使うのをやめたものの名前が、コードや文書に残っていないこと。

何かをやめると決めたら、消す PR で `retired.toml` に名前を足します。決めただけで消せないときは、消すための issue を立てて DECISIONS.md から参照します。
