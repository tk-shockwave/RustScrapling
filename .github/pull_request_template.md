<!-- AGENTS.md の「Pull request contract」に従ってください。 -->

Closes #

## 変更

<!-- 何を、なぜ変えたか。1 issue 1 PR。 -->

## 触った中心のファイル

<!-- 当てはまるものに x。中心のファイルの変更は小さく保つ。 -->
- [ ] `crates/rustscrapling-fetch/src/lib.rs`
- [ ] `crates/rustscrapling-fetch/src/learning.rs`
- [ ] `crates/rustscrapling-cli/src/network/execute.rs`
- [ ] `crates/rustscrapling-cli/src/browser_adapter.rs`
- [ ] どれも触っていない

## 受け入れの試験

<!-- issue の受け入れの条件ごとに、それを確かめる試験の名前。 -->

## 証拠

<!-- 実行したコマンドと終了コード。シェルがない場合はそう書く。 -->
- 基点: `origin/main` の <SHA>
- `scripts/pre_pr.sh`: 終了コード
- その他:

## 挙動

- [ ] 取得率を下げていない。速さか軽さのために下げるなら、所有者の判断へのリンク
- [ ] CLI・MCP・JSON 出力の形を変えたなら、CHANGELOG とリサーチスタックへの影響を書いた
- [ ] 未実装の選択肢は型付きのエラーを返し、成功を装っていない
