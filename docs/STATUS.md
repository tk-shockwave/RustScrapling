# RustScrapling の現在地（2026-12-23）

いまのリリース、構成、配備、測定をまとめた文書です。方針は [PRINCIPLES.md](PRINCIPLES.md)、決定の経緯は [DECISIONS.md](DECISIONS.md)、過去の報告は [archive/](archive/README.md) にあります。終わった作業の一覧や、コードから数えられる数は書きません。

## リリースと開発

- 最新のリリースは [v0.3.0](https://github.com/iiinno/RustScrapling/releases/tag/v0.3.0)（2026-12-15）です。`main` にはその後の変更が入っています。内容は [CHANGELOG.md](../CHANGELOG.md) を見てください。
- 作業ごとに枝とワークツリーを作り、PR を `main` へマージします。PR の決まりは [AGENTS.md](../AGENTS.md) にあります。
- 重い検査は、`main`、`integrate/*`、`full-ci` ラベルを付けた PR だけで走ります。実 Chrome の試験、リリース版の確認、Windows の試験がこれに当たります。
- サイトは `site/` から作り、`main` へのマージで公開します。

## 構成

- 取得は HTTP、ブラウザ、画面付きのブラウザの順に段を上げます。`auto` は、本文が薄いときや断られたときに次の段へ進みます。
- ブラウザは Chrome です。daemon に `RUSTSCRAPLING_LIGHTPANDA_PATH` を渡すと、軽い Lightpanda を先に試し、読めなかったページだけ Chrome で取ります（D-064、D-073）。
- Chrome で越えた Cloudflare の確認は、cookie を使って HTTP で再利用します（D-049、D-070）。
- daemon は、サイトごとにうまくいった段を覚えます。再起動の直後と 10 分ごとに HTTP から試し直します（D-050）。
- CLI、要求の指定、サイト別の読み取りは別のクレートです（D-072）。機能ごとの対応する経路は [ROUTES.md](ROUTES.md) にあります。

## 配備

- リサーチスタック（`iiinno/research-stack`）の取得は RustScrapling が受け持ちます。常駐サービスは置かず、必要なときにコマンドを直接呼びます。
- 実行ファイルは `~/services/research-stack/bin/rustscrapling` です。版と戻し方は同じ場所の `rustscrapling.VERSION` に書きます。いまの版は `main` の `c620a81` です（2026-12-23）。

## 測定

どの数値も、測った日の版とサイトの状態での結果です。違う表の数値は比べられません。

### ブラウザの組み合わせ（2026-12-23）

20 サイトを 5 周した結果です。条件と考察は D-073 にあります。

| 構成 | 取得（4 本並列 / 逐次） | 所要の合計（並列 / 逐次） | 最大メモリ（並列 / 逐次） |
|---|---:|---:|---:|
| Chrome だけ | 70 / 70（各 100 中） | 269 / 231 秒 | 3,073 / 1,378 MiB |
| Lightpanda、控えに Chrome | 70 / 70 | 224 / 228 秒 | 2,558 / 1,208 MiB |

サイトごとの結果は [site20-20261223.md](../bench/results/public/site20-20261223.md) にあります。20 サイトのうち 6 つは、逐次の測定で一度も取れていません。測り方は `bench/site20/` を見てください。

### ほかのツールとの比較（2026-12-04）

39 URL を 5 回ずつ取った結果です。当時のブラウザの構成で測ったもので、いまの構成では測り直していません。

| ツール | 取得率 | 成功数 |
|---|---:|---:|
| RustScrapling（cold / warm） | 97.4% | 190/195 |
| camoufox | 91.3% | 178/195 |
| 本家 Scrapling v0.5 StealthyFetcher | 87.2% | 170/195 |
| playwright | 87.2% | 170/195 |
| curl_cffi | 79.5% | 155/195 |
| 本家 Scrapling v0.5 Fetcher | 79.0% | 154/195 |
| crawl4ai | 77.9% | 152/195 |

## 残っている課題

- 4 本並列のときの最大メモリは約 2.5 GiB で、目標の 2.0 GiB に届いていません。
- YouTube の動画ページは本文が空になります（#534）。
- ほかの課題は [GitHub の issue](https://github.com/iiinno/RustScrapling/issues) にあります。
