#!/usr/bin/env python3
"""今の姿を書いた文書が、リポジトリの実物と合っているかを調べる。

  python3 scripts/check_docs.py

1. 文書のリンクと、`docs/...` のように書いたファイルの場所が実在する。
2. docs/ の直下と docs/compat/ の Markdown が、案内(README.md)に載っている。
3. 文書に書いた `rustscrapling <コマンド>` が、CLI にある。
4. docs/retired.toml に載せた名前が、記録のほかに残っていない。

決まりは docs/README.md にある。標準ライブラリだけを使う。
"""

import pathlib
import re
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[1]
# 当時の記録と、取得したままの資料。
RECORDS = ("docs/archive/", "docs/DECISIONS.md", "CHANGELOG.md", "bench/results/", "fixtures/")
LINK = re.compile(r"""(?:\]\(|(?:href|src|srcset)=")([^)"#?\s]+)""")
CODE_PATH = re.compile(
    r"`((?:docs|scripts|oracle|bench|crates|extensions|tests|fixtures|licenses|\.github)/[\w./-]+)`")

COMMAND = re.compile(r"\b(?:rustscrapling|rscr) ([a-z][a-z-]*)")


def tracked():
    out = subprocess.run(["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True)
    names = [name for name in out.stdout.decode().split("\0") if name]
    # 消したばかりで、まだコミットしていないファイルを除く。
    return [name for name in names if (ROOT / name).is_file()]


def text_of(name):
    try:
        return (ROOT / name).read_text(encoding="utf-8")
    except UnicodeDecodeError:
        return None


def ignored(path):
    """実行すると作られ、Git には入れない場所か。"""
    return any(subprocess.run(["git", "check-ignore", "-q", form], cwd=ROOT).returncode == 0
               for form in (path, f"{path.rstrip('/')}/"))


def missing_paths(name, text):
    """文書 `name` が指していて、実在しない場所。"""
    base = (ROOT / name).parent
    targets = [(target, base / target) for target in LINK.findall(text)
               if not re.match(r"[a-z][a-z0-9+.-]*:|/", target)]
    targets += [(target, ROOT / target) for target in CODE_PATH.findall(text)]
    return [target for target, path in targets if not path.exists() and not ignored(target)]


def cli_commands():
    """`rustscrapling` のサブコマンドの名前。定義の enum から読む。"""
    source = text_of("crates/rustscrapling-cli/src/cli_args.rs")
    body = source.split("pub(crate) enum Command {", 1)[1].split("\n}", 1)[0]
    return {name.lower() for name in re.findall(r"^    ([A-Z][a-z]+)\b", body, re.MULTILINE)} | {"help"}


def unlisted(names):
    """案内に載っていない文書。"""
    for index in ("docs/README.md", "docs/compat/README.md"):
        folder = index.rsplit("/", 1)[0]
        listing = text_of(index) or ""
        for name in names:
            parent, _, file = name.rpartition("/")
            if parent == folder and file.endswith(".md") and name != index and file not in listing:
                yield index, name


def retired_uses(rule, names):
    pattern = re.compile(rule["pattern"], re.IGNORECASE)
    skip = {"docs/retired.toml", *rule["allow"]}
    for name in names:
        if name in skip or name.startswith(RECORDS):
            continue
        if pattern.search(name):
            yield f"{name}: ファイル名"
        for number, line in enumerate((text_of(name) or "").splitlines(), 1):
            if pattern.search(line):
                yield f"{name}:{number}: {line.strip()[:120]}"


def problems():
    names = tracked()
    commands = cli_commands()
    for name in names:
        if name.endswith(".md") and not name.startswith(RECORDS):
            text = text_of(name) or ""
            for target in missing_paths(name, text):
                yield f"{name}: {target} がない"
            for command in sorted(set(COMMAND.findall(text)) - commands):
                yield f"{name}: `rustscrapling {command}` というコマンドはない"
    for index, name in unlisted(names):
        yield f"{index}: {name} が載っていない"
    for rule in tomllib.loads(text_of("docs/retired.toml"))["retired"]:
        for use in retired_uses(rule, names):
            yield f"やめたもの({rule['decision']})が残っている: {use}"


def main():
    found = list(problems())
    for problem in found:
        print(problem)
    print(f"check_docs: {len(found)} 件" if found else "check_docs: OK")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
