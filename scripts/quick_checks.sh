#!/bin/sh
# Fast checks to run before every push (the full gates run in CI):
# formatting, the Python tests of the scripts, and the documents.
set -e
cd "$(dirname "$0")/.."
cargo fmt --all -- --check
python3 -m unittest discover -s tests
python3 scripts/check_docs.py
echo "quick checks OK"
