"""Black-box tests for a compiled panel. Requires only Python's standard library."""
import json
from pathlib import Path
import random
import re
import subprocess
import sys

if not __debug__:
    raise SystemExit("Run without -O so assertions are enabled")
exe = Path(sys.argv[1] if len(sys.argv) > 1 else "./panel").resolve()
examples = Path(__file__).resolve().parents[1] / "examples" / "snapshots.jsonl"
rows = [json.loads(s) for s in examples.read_text(encoding="utf-8").splitlines()]
seed = rows[0]
states = ("RUNNING", "PREPARE", "SLICING", "PAUSE", "FINISH", "IDLE", "FAILED")
palette = re.compile(r"\x1b\[[0-9;]+m")


def run(raw, *flags, success=True):
    result = subprocess.run([str(exe), *flags], input=raw, capture_output=True, timeout=10)
    if success:
        assert result.returncode == 0, (flags, result.stderr[:300])
    else:
        assert result.returncode > 0, (flags, result.returncode)
        assert not result.stdout
    return result.stdout.decode("utf-8")


def encode(obj):
    return json.dumps(obj, separators=(",", ":"))


def compare(lines, separator="\n"):
    raw = (separator.join(lines) + separator).encode()
    plain = run(raw)
    color = run(raw, "--color")
    machine = run(raw, "--json")
    records = [json.loads(s) for s in machine.splitlines()]
    assert len(records) == len(lines), (len(records), len(lines))
    assert "\x1b" not in plain and "\x1b" not in machine
    assert palette.sub("", color) == plain
    assert "".join(r["display"] + "\n" for r in records) == plain
    assert all(r["source"] == "snapshot" and r["can_start"] is False for r in records)
    return records


def verify(obj, record):
    state = obj["state"]
    current = state in states and obj["age_s"] <= 30
    if obj["age_s"] > 30:
        expected = "STALE"
    elif state == "OFFLINE":
        expected = "OFFLINE"
    elif state not in states:
        expected = "UNKNOWN"
    elif obj["fault"] or state == "FAILED":
        expected = "FAULT"
    else:
        expected = state
    assert record["state"] == expected and record["current"] is current
    assert record["snapshot"] == obj
    screen = record["display"]
    assert "● " + expected in screen and "View only" in screen
    if not current:
        assert "Last report" in screen and "Nozzle" not in screen and "%" not in screen
    else:
        assert str(obj["progress"]) + "%" in screen
        assert screen.count("█") == obj["progress"] * 36 // 100
        assert screen.count("█") + screen.count("░") == 36
        assert str(obj["nozzle_c"]) + "°C" in screen
        if expected == "IDLE":
            assert "unverified" in screen
        if expected == "FINISH":
            assert "clear bed" in screen


rng = random.Random(1)
valid = rows + [dict(seed, state=s, age_s=a, fault=f)
                for s in states + ("OFFLINE", "NEW_STATE")
                for a in (0, 30, 31, 4294967295) for f in (0, 1, 4294967295)]
for _ in range(2500):
    n = rng.randrange(100000)
    valid.append(dict(seed, state=rng.choice(states + ("OFFLINE", "OTHER")),
                      progress=rng.randrange(101), layers=n, layer=rng.randrange(n + 1),
                      age_s=rng.randrange(50), minutes_left=rng.randrange(100000),
                      nozzle_c=rng.randrange(501), bed_c=rng.randrange(201),
                      fault=rng.choice([0, 0, 0, 1]), slots=seed["slots"][:rng.randrange(5)]))
for obj, record in zip(valid, compare(list(map(encode, valid)))):
    verify(obj, record)
compare([encode(o) for o in rows], "\r\n")

bad = ["", "{}", "[]", "null", "broken", encode(seed)[:-1], encode(seed) + " null",
       " " * 1025 + encode(seed), '{"state":"PAUSE",' + encode(seed)[1:]]
for key in seed:
    bad.append(encode({k: v for k, v in seed.items() if k != key}))
    bad.append(encode(dict(seed, **{key: None})))
for key, values in {
    "state": ["", "RUNNING\n", "x" * 17],
    "job": ["", "a\tb", "z\x1b[0m", "x" * 29, " ", "text\u202e"],
    "progress": [-1, 101, True, "45", 19.5, 2 ** 64],
    "layer": [101], "layers": [0, 100000], "minutes_left": [100000],
    "nozzle_c": [501], "bed_c": [201], "fault": [-1, 2 ** 32],
    "age_s": [-1, 2 ** 32], "slots": [["a"] * 5, [""], ["\r"], ["x" * 10], [1]]
}.items():
    bad.extend(encode(dict(seed, **{key: x})) for x in values)
for i, result in enumerate(compare(bad)):
    assert result["state"] == "INVALID" and result["snapshot"] is None, (i, bad[i][:90])
    assert not result["current"]
assert json.loads(run(b"", "--json"))["state"] == "INVALID"
unknown = run(encode(dict(seed, extra="DISCARD_THIS_FIELD")).encode(), "--json")
assert "DISCARD_THIS_FIELD" not in unknown
run(b"", "--help")
run(b"", "--unknown", success=False)
run(b"", "--color", "--json", success=False)
run(b"\xff", "--json", success=False)
run(b" " * (1024 * 1024 + 1), "--json", success=False)
print(f"PASS {len(valid)} snapshots, {len(bad)} invalid records, CLI and size checks")
