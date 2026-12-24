"""`loop/loop.py` が、決まりを破った記録を見つけ、正しい順に工程を進めることの試験。"""

import hashlib
import os
import pathlib
import shutil
import subprocess
import tempfile
import unittest

LOOP = pathlib.Path(__file__).resolve().parents[1] / "loop/loop.py"
SHA = "a" * 40

PLAN = '''session = "s1"
agent = "m1"
vendor = "anthropic"
[field]
uses = 3
failures = 1
[[source]]
url = "https://paper.example/1"
learned = "x"
[[failure]]
url = "https://broken.example/"
got = "x"
expected = "y"
[[bet]]
id = "B1"
metric = "success"
claim = "x"
because = ["https://broken.example/"]
baseline = "0/3"
target = "3/3"
stop = "x"
'''
DO = f'''session = "s2"
agent = "m1"
vendor = "anthropic"
[[change]]
bet = "B1"
pr = "https://github.com/x/y/pull/1"
head = "{SHA}"
'''
CHECK = f'''session = "s3"
agent = "m2"
vendor = "google"
[[verdict]]
bet = "B1"
head = "{SHA}"
result = "pass"
evidence = "B1.jsonl"
'''
ACT = '''session = "s4"
agent = "m1"
vendor = "anthropic"
loop_review = "x"
[[decision]]
bet = "B1"
action = "merge"
reason = "x"
[[question]]
id = "Q1"
text = "x"
'''
CYCLE = {"plan": PLAN, "do": DO, "check": CHECK, "act": ACT}
URLS = '[[url]]\nurl = "https://www.unseen.example/a"\n'


class LoopTest(unittest.TestCase):
    def setUp(self):
        # origin と、そこから取った clone。
        self.dir = pathlib.Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.origin, self.repo = self.dir / "origin", self.dir / "repo"
        (self.origin / "loop/cycles").mkdir(parents=True)
        shutil.copy(LOOP, self.origin / "loop/loop.py")
        (self.origin / "code.rs").write_text('let known = "https://known.example/";\n')
        self.git("init", "-q", "-b", "main", at=self.origin)
        self.commit(self.origin)
        subprocess.run(["git", "clone", "-q", self.origin, self.repo], check=True)

    def git(self, *args, at=None):
        env = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
               "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t"}
        subprocess.run(["git", *args], cwd=at or self.repo, env=env, check=True, capture_output=True)

    def commit(self, at=None):
        self.git("add", "-A", at=at)
        self.git("commit", "-qm", "x", at=at)

    def loop(self, *args):
        run = subprocess.run(["python3", "loop/loop.py", *args], cwd=self.repo, capture_output=True, text=True)
        return run.returncode, run.stdout + run.stderr

    def write(self, *steps, number=1, urls=URLS, **changed):
        """周の記録を `steps` の分だけ置く。`changed` は工程ごとの (元の文字列, 新しい文字列)。"""
        folder = self.repo / f"loop/cycles/{number:03}"
        folder.mkdir(parents=True, exist_ok=True)
        previous = ""
        for step in steps:
            text = CYCLE[step]
            if step in changed:
                self.assertIn(changed[step][0], text)
                text = text.replace(*changed[step])
            text = f"+++\n{previous}{text}+++\n本文\n"
            (folder / f"{step}.md").write_text(text)
            previous = f'previous = "{hashlib.sha256(text.encode()).hexdigest()}"\n'
        if "check" in steps:
            (folder / "B1.jsonl").write_text("{}\n")
            (folder / "urls.toml").write_text(urls)
        self.git("add", "-A")

    def test_a_complete_cycle_passes(self):
        self.write("plan", "do", "check", "act")
        self.assertEqual(self.loop("check"), (0, "loop: OK\n"))

    def test_each_broken_rule_is_reported(self):
        all_steps = ("plan", "do", "check", "act")
        cases = {
            "外部の情報がない計画": (("plan",), {"plan": ("[[source]]", "[[unused]]")}, "source が 1 件もない"),
            "実際に使っていない": (("plan",), {"plan": ("uses = 3", "uses = 0")}, "field.uses"),
            "根拠のない予測": (("plan",), {"plan": ('because = ["https://broken.example/"]', 'because = ["勘"]')}, "because"),
            "やめる条件がない": (("plan",), {"plan": ('stop = "x"', "")}, "stop がない"),
            "予測の扱いを書かない": (("plan", "do"), {"do": ('bet = "B1"', 'bet = "B2"')}, "ちょうど 1 回ずつ"),
            "同じセッション": (("plan", "do"), {"do": ('"s2"', '"s1"')}, "同じセッション"),
            "同じ会社の監査": (("plan", "do", "check"), {"check": ("google", "anthropic")}, "同じ会社"),
            "別の版を監査": (("plan", "do", "check"), {"check": (SHA, "b" * 40)}, "head と違う"),
            "証拠がない": (("plan", "do", "check"), {"check": ("B1.jsonl", "B9.jsonl")}, "B9.jsonl がない"),
            "既知のサイトで監査": (("plan", "do", "check"), {"urls": '[[url]]\nurl = "https://known.example/z"\n'}, "known.example"),
            "監査に落ちた取り込み": (all_steps, {"check": ('"pass"', '"fail"')}, "監査に通っていない"),
            "次の問いがない": (all_steps, {"act": ("[[question]]", "[[unused]]")}, "question が 1 件もない"),
            "工程を飛ばす": (("do",), {}, "前の工程の記録がない"),
        }
        for name, (steps, changed, expected) in cases.items():
            with self.subTest(name):
                shutil.rmtree(self.repo / "loop/cycles", ignore_errors=True)
                self.write(*steps, **changed)
                code, out = self.loop("check")
                self.assertEqual(code, 1, out)
                self.assertIn(expected, out)

    def test_a_record_cannot_be_changed_after_the_next_step(self):
        self.write("plan", "do")
        plan = self.repo / "loop/cycles/001/plan.md"
        plan.write_text(plan.read_text().replace("3/3", "1/3"))
        self.assertIn("書いた後に直された", self.loop("check")[1])

    def test_the_next_plan_answers_every_question(self):
        self.write("plan", "do", "check", "act")
        self.write("plan", number=2)
        self.assertIn("問い Q1 に答えていない", self.loop("check")[1])

    def test_a_harness_change_is_audited_in_the_next_cycle(self):
        harness = f'[[harness]]\nid = "H1"\npr = "x"\nhead = "{SHA}"\nwhy = "x"\n[[question]]'
        self.write("plan", "do", "check", "act", act=("[[question]]", harness))
        answered = ("[[bet]]", '[[answer]]\nquestion = "Q1"\ntext = "x"\n[[bet]]')
        self.write("plan", "do", "check", number=2, plan=answered)
        self.assertIn("verdict の対象は B1、H1 のはず", self.loop("check")[1])

    def test_steps_advance_through_the_pushed_branch(self):
        for number, step in enumerate(("plan", "do", "check", "act")):
            code, out = self.loop("next")
            self.assertEqual(code, 0, out)
            self.assertIn(f"1 周目の {step} を担当する", out)
            self.write(*("plan", "do", "check", "act")[:number + 1])
            self.commit()
            self.git("push", "-q", "origin", "loop/001")
        self.assertIn("main に入るのを待つ", self.loop("next")[1])
        self.git("merge", "-q", "loop/001", at=self.origin)
        self.assertIn("2 周目の plan", self.loop("next")[1])

    def test_the_auditor_is_not_shown_the_implementers_notes(self):
        self.loop("next")
        self.write("plan", "do", do=('bet = "B1"', 'bet = "B1"\nnote = "とても速くなった"'))
        self.commit()
        self.git("push", "-q", "origin", "loop/001")
        out = self.loop("next")[1]
        self.assertIn(SHA, out)
        self.assertNotIn("とても速くなった", out)

    def test_the_owner_can_pause_the_loop(self):
        (self.origin / "loop/PAUSED").write_text("")
        self.commit(self.origin)
        code, out = self.loop("next")
        self.assertEqual(code, 1)
        self.assertIn("PAUSED", out)


if __name__ == "__main__":
    unittest.main()
