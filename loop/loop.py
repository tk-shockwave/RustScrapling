#!/usr/bin/env python3
"""開発ループ(Plan → Do → Check → Act)の進行役。決まりは loop/README.md にある。

  python3 loop/loop.py next          # 次の工程を調べ、枝を切り替え、担当する人への指示を出す
  python3 loop/loop.py check         # 全周の記録を検査する(push の前と CI)
  python3 loop/loop.py fresh FILE    # 監査用の URL が、まだリポジトリに出ていないサイトかを調べる

標準ライブラリだけを使う。
"""

import hashlib
import os
import pathlib
import re
import subprocess
import sys
import tomllib
from urllib.parse import urlsplit

ROOT = pathlib.Path(__file__).resolve().parents[1]
STEPS = ("plan", "do", "check", "act")
METRICS = ("success", "speed", "weight")
HEADER = re.compile(r"\A\+\+\+\n(.*?)\n\+\+\+\n(.+)", re.DOTALL)

# 工程ごとの、一覧の名前と各行に要る項目。
ROWS = {
    "plan": {"source": ("url", "learned"), "failure": ("url", "got", "expected"),
             "bet": ("id", "metric", "claim", "because", "baseline", "target", "stop"),
             "answer": ("question", "text")},
    "do": {"change": ("bet", "pr", "head"), "dropped": ("bet", "reason")},
    "check": {"verdict": ("bet", "head", "result", "evidence")},
    "act": {"decision": ("bet", "action", "reason"), "harness": ("id", "pr", "head", "why"),
            "question": ("id", "text")},
}


def git(*args):
    return subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True, check=True).stdout.strip()


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def load(path):
    match = HEADER.match(path.read_text(encoding="utf-8"))
    if not match:
        raise ValueError("先頭に +++ で囲んだ TOML、続けて本文が要る")
    return tomllib.loads(match[1])


def cycles():
    """{周の番号: 置き場所}。番号の順。"""
    found = (ROOT / "loop/cycles").glob("[0-9][0-9][0-9]")
    return {int(path.name): path for path in sorted(found)}


def ids(record, table, key="bet"):
    return [row.get(key) for row in record.get(table, [])]


def hosts(path):
    """URL の一覧(bench/fair/urls.toml と同じ形)にあるホスト名。"""
    return sorted({urlsplit(row["url"]).hostname.removeprefix("www.")
                   for row in tomllib.loads(path.read_text(encoding="utf-8"))["url"]})


def seen(path):
    """`path` のホストのうち、その周の置き場所の外に、もう出ているもの。"""
    names = hosts(path)
    inside = path.resolve().parent.relative_to(ROOT)
    found = set()
    for name in names:
        pattern = rf"(^|[^A-Za-z0-9-]){re.escape(name)}($|[^A-Za-z0-9.-]|\.($|[^A-Za-z0-9]))"
        run = subprocess.run(["git", "grep", "-qiE", pattern, "--", ".", f":!{inside}"], cwd=ROOT)
        if run.returncode == 0:
            found.add(name)
    return sorted(found)


def shape_problems(step, record):
    for key in ("session", "agent", "vendor"):
        if not record.get(key):
            yield f"{key} がない"
    for table, fields in ROWS[step].items():
        for number, row in enumerate(record.get(table, []), 1):
            for field in fields:
                if row.get(field) in (None, ""):
                    yield f"{table} の {number} 行目に {field} がない"


def plan_problems(record, questions):
    for table in ("source", "bet"):
        if not record.get(table):
            yield f"{table} が 1 件もない"
    if not record.get("field", {}).get("uses"):
        yield "field.uses(RustScrapling を実際の調査に使った回数)がない"
    if len(record.get("failure", [])) != record.get("field", {}).get("failures"):
        yield "field.failures と failure の件数が違う"
    known = set(ids(record, "source", "url") + ids(record, "failure", "url"))
    for bet in record.get("bet", []):
        if bet.get("metric") not in METRICS:
            yield f"{bet.get('id')}: metric は {'、'.join(METRICS)} のどれか"
        if not set(bet.get("because", [])) <= known:
            yield f"{bet.get('id')}: because の URL が source にも failure にもない"
    for missing in sorted(set(questions) - set(ids(record, "answer", "question"))):
        yield f"前の周の問い {missing} に答えていない"


def cycle_problems(folder, before):
    """1 周ぶんの記録の問題。`before` は前の周の act。"""
    records, paths = {}, [folder / f"{step}.md" for step in STEPS]
    present = [path.exists() for path in paths]
    if present != sorted(present, reverse=True):
        yield folder.name, "前の工程の記録がない"
        return
    for index, (step, path) in enumerate(zip(STEPS, paths)):
        if not path.exists():
            break
        try:
            records[step] = record = load(path)
        except ValueError as error:
            yield path.name, str(error)
            return
        for problem in shape_problems(step, record):
            yield path.name, problem
        if index and record.get("previous") != digest(paths[index - 1]):
            yield path.name, f"previous が {STEPS[index - 1]}.md の SHA-256 と違う(書いた後に直された)"
        if record.get("session") in [other.get("session") for name, other in records.items() if name != step]:
            yield path.name, "前の工程と同じセッションで書いている"

    plan, do, check, act = (records.get(step) for step in STEPS)
    if plan:
        for problem in plan_problems(plan, ids(before, "question", "id")):
            yield "plan.md", problem
    # 監査するもの: この周の変更と、前の周の Act が出したハーネスの変更。
    heads = {row["id"]: row["head"] for row in before.get("harness", [])}
    if do:
        heads |= {row.get("bet"): row.get("head") for row in do.get("change", [])}
        covered = ids(do, "change") + ids(do, "dropped")
        if sorted(covered) != sorted(ids(plan, "bet", "id")):
            yield "do.md", "plan の bet を、change か dropped にちょうど 1 回ずつ書く"
    verdicts = {row.get("bet"): row for row in (check or {}).get("verdict", [])}
    if check:
        if check.get("vendor") == do.get("vendor"):
            yield "check.md", "Do と同じ会社のモデルが監査している"
        if verdicts.keys() != heads.keys():
            yield "check.md", f"verdict の対象は {'、'.join(sorted(heads)) or 'なし'} のはず"
        for name, row in verdicts.items():
            if row.get("result") not in ("pass", "fail", "unproven"):
                yield "check.md", f"{name}: result は pass、fail、unproven のどれか"
            if row.get("head") != heads.get(name):
                yield "check.md", f"{name}: 監査した head が、出された head と違う"
            if not (folder / str(row.get("evidence"))).is_file():
                yield "check.md", f"{name}: 証拠 {row.get('evidence')} がない"
        if not (folder / "urls.toml").is_file():
            yield "check.md", "監査用の URL の一覧 urls.toml がない"
        elif not act:
            for name in seen(folder / "urls.toml"):
                yield "urls.toml", f"{name} はもうリポジトリに出ている"
    if act:
        if sorted(ids(act, "decision")) != sorted(heads):
            yield "act.md", "監査した対象に、decision をちょうど 1 回ずつ書く"
        for row in act.get("decision", []):
            if row.get("action") not in ("merge", "revise", "drop"):
                yield "act.md", f"{row.get('bet')}: action は merge、revise、drop のどれか"
            if row.get("action") == "merge" and verdicts.get(row.get("bet"), {}).get("result") != "pass":
                yield "act.md", f"{row.get('bet')}: 監査に通っていないものを merge にしている"
        if not act.get("question"):
            yield "act.md", "question が 1 件もない(次の周の調査に渡す)"
        if not act.get("loop_review"):
            yield "act.md", "loop_review(ループの質の評価)がない"


def problems():
    before = {}
    found = cycles()
    if list(found) != list(range(1, len(found) + 1)):
        yield "loop/cycles: 番号が続いていない"
    for number, folder in found.items():
        if not (folder / "act.md").exists() and number != len(found):
            yield f"{folder.name}: 終わっていない周の後に、次の周がある"
        broken = list(cycle_problems(folder, before))
        for name, problem in broken:
            yield f"loop/cycles/{folder.name}/{name}: {problem}"
        before = load(folder / "act.md") if (folder / "act.md").exists() and not broken else {}


def barren(records):
    """取り込めた変更が 1 つもない周が、最後に何周続いているか。"""
    count = 0
    for record in reversed(records):
        if "merge" in ids(record, "decision", "action"):
            break
        count += 1
    return count


def rows(title, step, table, record):
    """決まった項目だけを出す。書き足された説明は、次の工程の人に見せない。"""
    print(f"\n{title}")
    for row in record.get(table, []):
        print("- " + "、".join(f"{key}: {row[key]}" for key in ROWS[step][table]))


def announce():
    if git("status", "--porcelain"):
        sys.exit("作業中の変更がある。新しい clone で始める。")
    git("fetch", "-q", "--prune", "origin")
    git("checkout", "-q", "--detach", "origin/main")
    done = len(cycles())
    number = done + 1
    branch = f"loop/{number:03}"
    if git("branch", "-r", "--list", f"origin/{branch}"):
        git("checkout", "-q", "-B", branch, f"origin/{branch}")
    folder = ROOT / f"loop/cycles/{number:03}"
    left = [step for step in STEPS if not (folder / f"{step}.md").exists()]
    if broken := list(problems()):
        sys.exit("記録に問題がある。所有者に知らせて止まる。\n" + "\n".join(broken))
    if not left:
        sys.exit(f"{number} 周目は終わっている。枝 {branch} の PR が main に入るのを待つ。")
    if (ROOT / "loop/PAUSED").exists():
        sys.exit("loop/PAUSED がある。所有者が消すまで止まる。")
    acts = [load(path / "act.md") for path in cycles().values() if (path / "act.md").exists()]
    if left[0] == "plan" and barren(acts) >= 2:
        sys.exit("取り込めた変更がない周が 2 周続いた。所有者に判断を求めて止まる。")

    step = left[0]
    if step == "plan":
        git("checkout", "-q", "-B", branch, "origin/main")
    index = STEPS.index(step)
    session = os.environ.get("T3CODE_THREAD_ID") or os.environ.get("CLAUDE_CODE_SESSION_ID") or "<このセッションの ID>"
    print(f"{number} 周目の {step} を担当する。枝は {branch}。\n"
          f"先に loop/README.md と loop/{step}.md を読み、loop/cycles/{number:03}/{step}.md に記録を書く。\n"
          f"記録の先頭:\n\n+++\nsession = \"{session}\"\nagent = \"<モデルの名前>\"\nvendor = \"<作った会社>\"")
    if index:
        print(f'previous = "{digest(folder / f"{STEPS[index - 1]}.md")}"')
    print("+++")
    before = acts[-1] if acts else {}
    if step == "plan":
        rows("答える問い:", "act", "question", before)
    if step == "check":
        # Do の説明は渡さない。先に読むと、測る前に結論が決まる。
        rows("予測:", "plan", "bet", load(folder / "plan.md"))
        rows("監査する変更:", "do", "change", load(folder / "do.md"))
        rows("監査するハーネスの変更:", "act", "harness", before)


def main():
    command = sys.argv[1:]
    if command == ["next"]:
        announce()
    elif command == ["check"]:
        found = list(problems())
        print("\n".join(found) or "loop: OK")
        return 1 if found else 0
    elif len(command) == 2 and command[0] == "fresh":
        old = seen(pathlib.Path(command[1]).resolve())
        print("\n".join(f"{name}: もうリポジトリに出ている" for name in old) or "fresh: OK")
        return 1 if old else 0
    else:
        print(__doc__)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
