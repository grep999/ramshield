#!/usr/bin/env python3
"""Deterministic integrity checks for RamShield's stable invariant catalogue."""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CATALOG = ROOT / "docs" / "INVARIANTS_CATALOG.md"
INDEX = ROOT / "docs" / "INVARIANTS_INDEX.md"
STATE = ROOT / "docs" / "INVARIANTS_CURRENT_STATE.md"
STABILIZATION = ROOT / "docs" / "INVARIANT_STABILIZATION_2026-12-07.md"

EXPECTED_PREFIX_COUNTS = {
    "SYS": 12,
    "BGI": 11,
    "BGP": 15,
    "CGN": 13,
    "CFG": 12,
    "DET": 15,
    "DSC": 14,
    "ENF": 20,
    "FRC": 10,
    "MSH": 15,
    "MET": 12,
    "PRO": 12,
    "STO": 12,
    "TYP": 10,
    "XDP": 15,
    "WAL": 12,
    "DSH": 14,
    "ENG": 18,
    "IPC": 11,
    "CLI": 7,
    "DOC": 7,
    "ENT": 10,
    "OPS": 31,
    "LIB": 6,
    "FLOW": 15,
}
EXPECTED_TOTAL = 329
EXPECTED_MODULE_LOCAL = 271


def fail(message: str) -> None:
    print(f"INVARIANT CATALOG FAIL: {message}", file=sys.stderr)
    raise SystemExit(1)


for required in (CATALOG, INDEX, STATE, STABILIZATION, ROOT / "src" / "INVARIANTS.md"):
    if not required.is_file():
        fail(f"required file missing: {required.relative_to(ROOT)}")

catalog_text = CATALOG.read_text(encoding="utf-8")
index_text = INDEX.read_text(encoding="utf-8")
state_text = STATE.read_text(encoding="utf-8")
stabilization_text = STABILIZATION.read_text(encoding="utf-8")

ids = re.findall(r"^\| ([A-Z][A-Z0-9]*-\d{3}) \|", catalog_text, re.MULTILINE)
if len(ids) != EXPECTED_TOTAL:
    fail(f"expected {EXPECTED_TOTAL} invariant IDs, found {len(ids)}")
if len(set(ids)) != len(ids):
    duplicates = sorted({item for item in ids if ids.count(item) > 1})
    fail(f"duplicate invariant IDs: {', '.join(duplicates)}")

prefix_counts: dict[str, int] = {}
for invariant_id in ids:
    prefix = invariant_id.split("-", 1)[0]
    prefix_counts[prefix] = prefix_counts.get(prefix, 0) + 1
if prefix_counts != EXPECTED_PREFIX_COUNTS:
    fail(f"prefix inventory changed: expected {EXPECTED_PREFIX_COUNTS}, found {prefix_counts}")

module_local = sum(
    count for prefix, count in prefix_counts.items() if prefix not in {"SYS", "OPS", "FLOW"}
)
if module_local != EXPECTED_MODULE_LOCAL:
    fail(f"expected {EXPECTED_MODULE_LOCAL} module-local invariants, found {module_local}")

# Every relative link in the canonical index must resolve inside this repository.
for raw_target in re.findall(r"\]\(([^)]+)\)", index_text):
    if raw_target.startswith(("http://", "https://", "mailto:", "#")):
        continue
    target = raw_target.split("#", 1)[0]
    resolved = (INDEX.parent / target).resolve()
    try:
        resolved.relative_to(ROOT)
    except ValueError:
        fail(f"index link escapes repository: {raw_target}")
    if not resolved.exists():
        fail(f"broken index link: {raw_target}")

# The index, state register and stabilization record must refer to one source baseline.
baseline_patterns = (
    (index_text, r"\*\*Baseline:\*\* current `master` at `([0-9a-f]{40})`", "index"),
    (state_text, r"\*\*Current baseline:\*\* `master` — `([0-9a-f]{40})`", "state register"),
    (stabilization_text, r"\*\*Code baseline:\*\* `master` at `([0-9a-f]{40})`", "stabilization record"),
)
baselines = []
for text, pattern, label in baseline_patterns:
    match = re.search(pattern, text)
    if not match:
        fail(f"cannot read source baseline from {label}")
    baselines.append(match.group(1))
if len(set(baselines)) != 1:
    fail(f"source baselines disagree: {baselines}")

if "## 4A. Current-master stabilization findings" not in catalog_text:
    fail("current-master status overlay is missing")
if "329 stable IDs" not in stabilization_text:
    fail("stabilization record does not identify the stable catalogue size")

print(
    "INVARIANT CATALOG PASS: "
    f"{len(ids)} unique IDs; {module_local} module-local; "
    f"{prefix_counts['OPS']} operational; {prefix_counts['SYS']} system; "
    f"{prefix_counts['FLOW']} transitions; baseline {baselines[0]}"
)
