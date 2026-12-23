"""`scripts/check_docs.py` が、ずれた文書を見つけることの試験。"""

import pathlib
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "scripts"))
import check_docs  # noqa: E402

GOOD = {
    ".gitignore": "out/\n",
    "docs/README.md": "[状態](STATUS.md) `scripts/run.py` `rustscrapling auto <URL>`",
    "docs/STATUS.md": "`bench/out/` に書き出す。[外部](https://example.com/x.md)",
    "docs/compat/README.md": "",
    "docs/archive/OLD.md": "oldtool と [なくなった文書](GONE.md) と `rustscrapling gone`",
    "docs/retired.toml": '[[retired]]\npattern = "oldtool"\ndecision = "D-1"\nallow = ["src/read.rs"]\n',
    "scripts/run.py": "",
    "src/read.rs": "oldtool",
    "crates/rustscrapling-cli/src/cli_args.rs": "pub(crate) enum Command {\n    Auto {\n    },\n}\n",
}


class CheckDocsTest(unittest.TestCase):
    def problems(self, **changed):
        with tempfile.TemporaryDirectory() as root:
            for name, text in {**GOOD, **changed.get("files", {})}.items():
                path = pathlib.Path(root, name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            subprocess.run(["git", "add", "-A"], cwd=root, check=True)
            before, check_docs.ROOT = check_docs.ROOT, pathlib.Path(root)
            try:
                return list(check_docs.problems())
            finally:
                check_docs.ROOT = before

    def test_a_consistent_tree_has_no_problems(self):
        self.assertEqual(self.problems(), [])

    def test_each_kind_of_drift_is_reported(self):
        cases = {
            "リンク切れ": ("docs/STATUS.md", "[手順](STEPS.md)", "STEPS.md がない"),
            "場所の誤り": ("docs/STATUS.md", "`scripts/gone.py`", "scripts/gone.py がない"),
            "ないコマンド": ("docs/STATUS.md", "`rscr get URL`", "`rustscrapling get`"),
            "案内にない文書": ("docs/NEW.md", "", "docs/NEW.md が載っていない"),
            "やめた名前": ("src/main.rs", "// OldTool を起動する", "src/main.rs:1"),
        }
        for kind, (name, text, expected) in cases.items():
            with self.subTest(kind):
                found = self.problems(files={name: text})
                self.assertEqual(len(found), 1, found)
                self.assertIn(expected, found[0])


if __name__ == "__main__":
    unittest.main()
