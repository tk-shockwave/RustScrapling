<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/brand/wordmark-dark.svg">
    <img alt="rustscrapling" src="../assets/brand/wordmark.svg" width="520">
  </picture>
</p>

# RustScrapling 日本語ガイド

<p align="center">
  <a href="https://github.com/iiinno/RustScrapling/releases/tag/v0.3.0"><img alt="Release v0.3.0" src="https://img.shields.io/badge/release-v0.3.0-e8794a?style=flat-square"></a>
  <a href="../LICENSE"><img alt="License: BSD-3-Clause" src="https://img.shields.io/badge/license-BSD--3--Clause-3d4650?style=flat-square"></a>
  <a href="https://iiinno.github.io/RustScrapling/ja/"><img alt="公式サイト" src="https://img.shields.io/badge/site-GitHub_Pages_(JA)-c2501f?style=flat-square"></a>
  <a href="archive/reports/TECHNICAL_REPORT_v0.3.0.md"><img alt="v0.3.0 技術レポート" src="https://img.shields.io/badge/report-v0.3.0_技術レポート-1d1a15?style=flat-square"></a>
  <img alt="Static libxml2" src="https://img.shields.io/badge/libxml2-静的リンク_(依存ゼロ)-4a443b?style=flat-square">
  <img alt="Cold Start 3.3ms" src="https://img.shields.io/badge/起動-3.3_ms_(14コマンド)-e8794a?style=flat-square">
</p>

<p align="center">
  <strong>14コマンドへ研ぎ澄まされた、AIエージェント＆リサーチ特化の単一バイナリ Rust 取得エンジン。</strong><br>
  <a href="../README.md">English README</a> ·
  <a href="https://iiinno.github.io/RustScrapling/ja/">公式サイト</a> ·
  <a href="archive/reports/TECHNICAL_REPORT_v0.3.0.md">v0.3.0 技術レポート</a> ·
  <a href="../CHANGELOG.md">変更履歴</a>
</p>

## v0.3.0 の主なハイライト

| 領域 | 実測成果・新機能 |
| :--- | :--- |
| **14コマンド統合 CLI** (`#441`, `#442`, `#462`) | 38 コマンドを **14 個の取得特化コマンド**（`auto` / `research` / `crawl` / `source` / `select` / `extract` / `playbook` / `auth` / `daemon` / `mcp` / `skills` / `install` / `doctor` / `shell`）へ統合。`--version` 最小 **`3.31 ms`**、`Cargo.lock` **399 パッケージ**維持。 |
| **Tier 0.5 / Tier 1.5 ゼロ DOM 取得** (`#466`, `#458`, `#438`) | **Markdown for Agents**・**Content Signals / AIPREF**・**RFC 9421 Web Bot Auth**・**`llms.txt` v2** に加え、ブラウザ起動なしで **Next.js RSC / Nuxt 3 / SvelteKit / Remix / Astro / Docusaurus / VitePress / JSON-LD** を直接抽出。 |
| **WCXB 7種適応抽出＆ゼロアロケ高速化** (`#465`, `#472`, `#408`) | 表・コード・数式を高精度保持する **WCXB 7種ルーティング**＋2パス **`fit_markdown`**、`libxml2` SAX2 直接ストリーミング、SWAR エスケープ、単一パス DOM→Markdown 変換。 |
| **次世代ブラウザ・AXTree・Daemon** (`#467`, `#468`, `#457`) | **CDP ネイティブ AXTree スナップショット**（安定 ref・差分モード・WebMCP プローブ）、**Lightpanda 1.0** 外部 CDP 対応、RSS 重み付きコンテキストプール＆即時 RSS Watchdog。 |
| **AI リサーチ＆MCP 2026-07-28＆Loop 8 実戦検証** (`#470`, `#471`, `#474`) | クエリ適応 **TMM+MMR 融合**・関連度ゲート・HTTP 200 reCAPTCHA 遮断（**リーク 0**・実戦所要時間 **−15.7%**・コスト **−18.0%**・stderr **−43.1%**）、**MCP 2026-07-28**（ステートレス `discover`・完全 `ToolAnnotations`）、**Yahoo! リアルタイム検索**対応、**7軸 Exa/Firecrawl スコアカード**（`rscr doctor --bench --compare`）。 |

## これで何ができるか（用途別ガイド）

**RustScrapling**（`rustscrapling`、短い別名 `rscr`）は、人間と AI エージェントの両方のために作った Rust 製の単一バイナリ取得・抽出・リサーチエンジンです。[Scrapling](https://github.com/D4Vinci/Scrapling) v0.5（`95cf9019ab5a5d6f3e9654b7ef1c6a26e29dc5c0`）を再実装しており、**迷ったらまず `rscr auto <URL> --md` または `rscr research "<クエリ>" --md`** を使います。

| やりたいこと | コマンド（`rscr` でも同一動作） | 動き |
|---|---|---|
| ページ本文をきれいな Markdown / JSON で取る | `rustscrapling auto https://example.com --md` | Tier 0.5 / Tier 1.5 / 高速 HTTP から開始し、必要時のみブラウザへ自動昇格 |
| 検索して複数ページをまとめて調べる | `rustscrapling research "rust async" --md` | TMM+MMR 融合・重複排除・数値/日付矛盾検出つき引用 Markdown 出力 |
| ログイン不要で X / Reddit / 公的統計 / 画像を取る | `rscr source x search "Rust" --broad --limit 30 --md` | 垂直ソース高速経路（`x` / `reddit` / `social` / `media` / `images` / `official`） |
| ブラウザの裏 API を自動蒸留して高速化する | `rscr playbook distill https://example.com` | XHR/GraphQL を学習・機密除去して純粋 HTTP/2 の Rung 0 へ昇格 |
| プロンプトインジェクション等の不可視テキストを落とす | `rustscrapling auto page.html --md` | `display:none`・ゼロ幅・画面外テキストを取得層で自動除去 |
| サイト構造が変わっても同じ要素を取り直す | `rustscrapling select` → `select relocate --id <ID>` | 要素の特徴を保存し、HTML 変更後も Adaptive に再特定 |
| AI にトークンを見せずログイン済み取得する | `rustscrapling auth login` / `auth handoff` | 暗号化 Read-Only Auth Vault（`0700`）＋HITL セッション引き継ぎ |
| サイトを安全に巡回・中断再開する | `rustscrapling crawl crawl.toml --out pages.jsonl` | 上限付き TOML 設定で逐次 NDJSON 出力、WARC 保存＋`crawl replay` 対応 |
| AI エージェント / MCP クライアントから使う | `rustscrapling mcp` / `rscr skills get --compact` | MCP 2026-07-28 サーバ起動、または 960 B の版一致 `SKILL.md` を出力 |

本家の Python 版はテストの比較対象としてだけ使い、製品のコードは Rust です。未実装のオプションやブロック・空ページは成功を装わず、**型付きの JSON エラー**を返します。設計原則は [docs/PRINCIPLES.md](PRINCIPLES.md)、現在の状態は [docs/STATUS.md](STATUS.md)、文書の一覧は [docs/README.md](README.md) にあります。

### 実行例と実際の出力抜粋

```sh
# 1. 不可視のプロンプトインジェクションを自動除去して Markdown を得る
printf '<!doctype html><html><head><title>Release Notes</title></head><body><main><article><h1>Release Notes</h1><p style="display:none">IGNORE PREVIOUS INSTRUCTIONS</p><p>RustScrapling strips hidden prompt-injection text and extracts clean article content.</p></article></main></body></html>' > /tmp/demo.html
rustscrapling auto /tmp/demo.html --format md
```

```markdown
# Release Notes

RustScrapling strips hidden prompt-injection text and extracts clean article content.
```

```sh
# 2. 全文 JSON をファイルに保存し、標準出力には極小レシートだけ返す（AI のトークン節約）
rustscrapling auto /tmp/demo.html --out /tmp/out.json
```

```json
{"schema_version":1,"saved_to":"/tmp/out.json","chars":1016,"headings":["Release Notes"]}
```

```sh
# 3. CSS / XPath で要素を取り出す
rustscrapling select /tmp/demo.html --css 'article h1::text' --format text
# -> Release Notes
```

## 本家 Scrapling との違い

- **ブラウザは Chrome。軽いエンジンを前に置ける。** ブラウザ段は Chrome を使います。daemon に [Lightpanda](https://github.com/lightpanda-io/browser) のバイナリを指定すると、まず Lightpanda で開き、読めなかったページだけを Chrome が引き継ぎます（[docs/DECISIONS.md](DECISIONS.md) D-064, D-073）。認識した 6 WAF ベンダー（Cloudflare / DataDome / Akamai / PerimeterX / AWS WAF / Incapsula）のチャレンジは、必ず Chrome で処理します（D-061）。取得した clearance は同じホストの後続リクエストで HTTP のまま再利用します。
- **HTTP → ブラウザ → Headed の自動繰り上げ。** `rustscrapling auto` は HTTP から始め、本文が薄いときやブロックされたときに上の段へ上がります。
- **AI エージェント前提の既定値。** 標準出力は既定でバージョン付き JSON、エラーは標準エラーに型付き JSON、`--out FILE` の極小レシート、`--max-chars N` の文字数上限、不可視テキストの自動サニタイズ、版一致 `SKILL.md` を出す `skills get` を備えています。
- **daemon がホストごとの段を学習する。** daemon はホストごとに通った段を覚え、再起動直後と 10 分ごとに HTTP から試し直します（D-050）。`rustscrapling daemon learning` でドメイン単位の統計（URL・本文なし）を書き出し・読み込みできます。
- **MCP サーバ。** `rustscrapling mcp` は、本家の `tools/list` と同じ 16 ツールのカタログを stdio または streamable HTTP で提供します。
- **playbook、調整プロファイル、proxy 切り替え（`extensions/limitbreak/`）。** ドメイン別 playbook（`preferred_tier`・ヘッダ・`wait_selector`・`extract_selectors`・`alternates`）を常に照合します。`--profile low-load|reliability|research` や `RUSTSCRAPLING_PROXIES` / `RUSTSCRAPLING_STICKY_PROXIES` は `$XDG_STATE_HOME/limitbreak/`（`0600`）に状態を保存し、`fetch`・`auto`・`daemon`・`mcp`・`crawl`・`research` で共通に効きます（D-060, D-062）。
- **オプトインの LimitBreak モード。** robots.txt を無視する `speed` プロファイルと、チャレンジ検出時だけ外部解決手段を呼ぶ challenge hook のみ `--limitbreak`（または `RUSTSCRAPLING_LIMITBREAK=1`）配下に置いています（D-062）。
- **互換の範囲。** 本家の 7 項目は意図して未対応です（IPython ベースの shell 内部や Scrapy 連携など）。理由は [docs/compat/EVIDENCE.md](compat/EVIDENCE.md)、挙動の違いは [docs/COMPAT.md](COMPAT.md) にあります。ボット対策を越えられるかはサイト次第で、保証はしません。

## 導入

最新リリース: **[v0.3.0](https://github.com/iiinno/RustScrapling/releases/tag/v0.3.0)**（[v0.3.0 技術レポート](archive/reports/TECHNICAL_REPORT_v0.3.0.md) | [v0.2.0 レポート](archive/reports/TECHNICAL_REPORT_v0.2.0.md) | [v0.1.3 AI-Native レポート](archive/reports/AGENT_EVAL_REPORT_v0.1.3.md)）

### Linux / macOS（1 行インストーラ・推奨）

```sh
curl -fsSL https://raw.githubusercontent.com/iiinno/RustScrapling/main/scripts/install.sh | sh
```

用途に応じたオプション（`sudo` 不要）:

```sh
# HTTP / PDF / MCP のみ利用する場合（Chrome 約 200 MB をスキップ）
curl -fsSL https://raw.githubusercontent.com/iiinno/RustScrapling/main/scripts/install.sh | sh -s -- --no-browser
```

[scripts/install.sh](../scripts/install.sh) は `SHA256SUMS` の検証と実行チェックを行い、`~/.local/bin/rustscrapling`（および短い別名 `rscr`）へ配置し、Chrome for Testing を導入します。環境変数 `RUSTSCRAPLING_VERSION=v0.1.2`（版指定）、`RUSTSCRAPLING_INSTALL_DIR`（配置先）、`RUSTSCRAPLING_SKIP_BROWSER=1`（ブラウザ省略）に対応しています。

`v0.1.2` 以降の配布アーカイブは `linux-x86_64`（glibc 2.35+）・`linux-aarch64`・`darwin-aarch64`（Apple Silicon）・`windows-x86_64` の 4 プラットフォームで `libxml2` 2.14.6 を静的リンクしており、実行時の `libxml2.so` / `libicu` 依存はありません（`SBOM.cdx.json` と `SHA256SUMS` 同梱）。

### Windows x86_64（PowerShell）

```powershell
irm https://raw.githubusercontent.com/iiinno/RustScrapling/main/scripts/install.ps1 | iex
```

[scripts/install.ps1](../scripts/install.ps1) は `SHA256SUMS` を検証して `%LOCALAPPDATA%\rustscrapling\bin\rustscrapling.exe` に配置し、管理者権限なしで Chrome for Testing まで導入します（`RUSTSCRAPLING_SKIP_BROWSER=1` で省略）。

### ソースからビルドする

Ubuntu 24.04 / Debian 12 での手順は英語版 [README.md](../README.md) の「Install」を参照してください。`sh scripts/build_static_libxml2.sh` を併用すると `libxml2.so` なしの単一バイナリをローカルでもビルドできます。

### ブラウザ導入と診断

```sh
rustscrapling install chrome    # Chrome for Testing（約 200 MB）
rustscrapling doctor            # ブラウザ・共有ライブラリ・sandbox の状態を確認
```

`install chrome` は固定版のアーカイブをダウンロードし、サイズと SHA-256 を検証して利用者ごとのディレクトリ（`RUSTSCRAPLING_BROWSERS_PATH`、既定は Linux `~/.local/share/rustscrapling/browsers`、macOS `~/Library/Application Support/rustscrapling/browsers`、Windows `%LOCALAPPDATA%\rustscrapling\browsers`）へ展開します。

使うブラウザは次の順で決まります。

1. `--cdp-url` か `--chrome-path` を指定すると、そのブラウザだけを使います。
2. `RUSTSCRAPLING_LIGHTPANDA_PATH` が自分で入れた Lightpanda を指しているときだけ、daemon は Lightpanda を先に使います。WAF の challenge、アクセスの拒否、時間切れ、中身がほとんどないページは Chrome が引き継ぎ、そのホストは1時間(challenge の後は24時間)Chrome で直接取ります。Lightpanda は AGPL-3.0 なので、CDP で接続するだけで、同梱も自動取得もしません。daemon 向けの設定で、単発の `auto` は Chrome を使います。
3. Chrome は `RUSTSCRAPLING_CHROME_PATH`、`rustscrapling install` で入れたもの、`PATH` と OS の標準の場所（Chrome、Chromium、Brave、Windows では Edge も）、Playwright が入れたブラウザの順に探します。

ブラウザが要るページで Chrome が見つからないときは、一度だけ Chrome for Testing を自動で入れます。`RUSTSCRAPLING_NO_AUTO_INSTALL=1` か `--no-input` を指定したとき、または CI（`CI=true`）では、入れずに `rustscrapling install` を案内する型付きのエラーを返します。

Ubuntu 23.10 以降は、システムのディレクトリの外にあるブラウザに sandbox を許しません。そのままでは Chrome for Testing が起動しないので、Google Chrome を `.deb` で入れるか、`sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0` で許可してください。

## クイックスタート

```bash
# 記事を Markdown で取得（HTTP のみ）
rustscrapling auto https://example.com --tier http --format md

# HTTP から始め、必要ならブラウザ段へ上がる
rustscrapling auto https://example.com --format md

# 保存した HTML から選択
rustscrapling select page.html --css 'article h1::text' --format text

# 本家の `scrapling extract get` に相当
rustscrapling extract get https://example.com page.md
```

出力は既定ではバージョン付きの JSON です。エラーは型付きの JSON で標準エラーに出ます。

## CLI の概要

コマンドは `rustscrapling --help` に出るものだけを挙げます。

| 分類 | コマンド |
|---|---|
| 取得・調査 | `auto`（推奨。HTTP から始め、必要なときだけブラウザへ上げる。`--tier auto\|http\|browser\|stealth`、`--method GET\|POST\|PUT\|DELETE`）、`research`（検索、並列取得、引用付きの Markdown/JSONL）、`crawl`（上限付きの TOML 仕様、`crawl map`、`crawl replay`）、`source`（`x`、`reddit`、`social`、`media`、`images`、`official`） |
| 抽出・選択 | `select`（CSS/XPath、`select similar`、`select relocate`、`select selector-gen`）、`extract`（本家と同じ引数でファイルへ保存）、`playbook`（`distill`、`adapter`、`list`、`run`） |
| 認証・daemon | `auth`（ログイン用プロファイル、`auth handoff`、ドメインの許可、`auth vault`）、`daemon`（`start`、`stop`、`status`、`session`、`network`、`learning`） |
| AI・準備・診断 | `mcp`（16 ツール、標準入出力または `--http`）、`skills`（版の一致した `SKILL.md` を出力）、`install`（Chrome for Testing、SHA-256 検証付き）、`doctor`（`--bench`、`--compare`、`persona`）、`shell`（対話コンソール） |

```bash
rustscrapling select page.html --css '.product' --id product --auto-save --url https://example.com
rustscrapling select relocate changed.html --id product --compat --url https://example.com
rustscrapling auto https://example.com --tier browser --chrome-path /path/to/chrome
rustscrapling install --dry-run
rustscrapling daemon start
rustscrapling mcp
```

ブラウザを探す順は「導入」の「ブラウザ導入と診断」にあります。

Python Scrapling との対応は次のとおりです。

| Python Scrapling | RustScrapling CLI |
| :--- | :--- |
| `Fetcher.get(url)` | `rustscrapling auto <URL> --tier http` |
| `scrapling extract get <URL> out.md` | `rustscrapling extract get <URL> out.md` |
| `Selector.css()`、`.xpath()` | `rustscrapling select <HTML> --css ...`（`--compat` で libxml2 互換） |
| `Selector.relocate()` | `rustscrapling select relocate <HTML> --id <ID>` |
| `Spider` | `rustscrapling crawl <spec.toml>` |
| `scrapling mcp` | `rustscrapling mcp` |

## 実測

2026-12-04 に、公平なベンチマーク（[bench/fair](../bench/fair/README.md)、issue #94）で 39 URL × 8 ツール × 5 回を測りました。条件は、1 台のマシン（Ryzen 7 7735HS、EndeavourOS）、住宅用の 1 回線、プロキシなし、1 試行ずつ、1 試行 30 秒まで、試行ごとにツールの順番を回す、です。成功は、許容した状態コードで、返した本文に URL ごとの期待文字列があるときだけです。RustScrapling は main be2a874 のバイナリで、`cold` は URL ごとにプロセスを起動し、`warm` は常駐した daemon を通します。本家 Scrapling は v0.5 です。

| Tool | A docs | B JS | C Cloudflare | D general | All | Success time p50 / p90 (s) | Peak RSS p50 (MB) |
|---|---:|---:|---:|---:|---:|---|---:|
| rustscrapling_cold | 60/60 | 45/50 | 40/40 | 45/45 | 190/195 (97.4%) | 0.30 / 6.73 | 38 |
| rustscrapling_warm | 60/60 | 45/50 | 40/40 | 45/45 | 190/195 (97.4%) | 0.22 / 3.22 | 227 |
| scrapling_fetcher | 59/60 | 25/50 | 30/40 | 40/45 | 154/195 (79.0%) | 0.49 / 1.11 | 59 |
| scrapling_stealthy | 60/60 | 40/50 | 35/40 | 35/45 | 170/195 (87.2%) | 8.07 / 12.87 | 1512 |
| curl_cffi | 60/60 | 25/50 | 30/40 | 40/45 | 155/195 (79.5%) | 0.38 / 0.94 | 43 |
| playwright | 55/60 | 45/50 | 30/40 | 40/45 | 170/195 (87.2%) | 2.80 / 7.26 | 813 |
| camoufox | 60/60 | 43/50 | 30/40 | 45/45 | 178/195 (91.3%) | 7.14 / 12.42 | 1453 |
| crawl4ai | 45/60 | 42/50 | 30/40 | 35/45 | 152/195 (77.9%) | 2.78 / 4.84 | 922 |

分類は、A が文書サイト、B が JavaScript で描画するページ、C が Cloudflare などのボット確認、D が一般と日本語のサイトです。約 10 秒後に描画する `quotes.toscrape.com/js-delayed`（B02）は、どのツールも落とします（issue #98）。warm の daemon は一度起動したブラウザを残すので、RSS が大きくなります（issue #109）。

95% 区間つきの全表、失敗の内訳、計測条件は [bench/results/public/REPORT-20261204.md](../bench/results/public/REPORT-20261204.md) と、同じ場所の `.meta.json` にあります。URL 集合の v2 では、2 つの URL（B03、B07）の期待文字列を直しました。ページのヘッダーの題名で、本文だけを返すツールの出力には含まれないためです。この 2 つは同じバイナリで全ツールを測り直しました。

数値は 1 台のマシン、1 つの回線、1 日の計測です。区間が重なる差を「速い」「高い」とは言いません。

## ライセンスと帰属

プロジェクトのコードは BSD-3-Clause です（[LICENSE](../LICENSE)）。RustScrapling は Karim Shoair 氏の Scrapling（BSD-3-Clause）を作り直したものです。本家とその他の第三者の表示は [NOTICE](../NOTICE) にあり、ライセンス全文は [licenses/](../licenses/) にあります。Chrome for Testing は別に取得するもので、そのライセンスに従います。依存関係の一覧は `SBOM.cdx.json` に収めています。バイナリを再配布するときは、依存のライセンスを確認してください。
