"""Bounded requests and replies for the local A1 workflow. No path or command fields."""

import hashlib
import json
import re
import time

MAX = 12 * 1024 * 1024
RGB = ("FFFFFF", "3F8E43", "6F5034", "F72323", "000000", "0000FF", "FFFF00")


def check(ok):
    if not ok:
        raise ValueError("Invalid request")


def short(x):
    return type(x) is str and bool(re.fullmatch("[a-f0-9]{32}", x))


def sha(x):
    return type(x) is str and bool(re.fullmatch("[a-f0-9]{64}", x))


def label(x):
    return type(x) is str and bool(re.fullmatch("[A-Za-z0-9][A-Za-z0-9_-]{0,47}", x))


def integer(x, lo, hi):
    return type(x) is int and lo <= x <= hi


def decimal(x, lo, hi):
    return type(x) in (int, float) and lo <= x <= hi


def valid_list(arr, n):
    return type(arr) is list and 1 <= len(arr) <= n


def dump(x):
    data = json.dumps(
        x, ensure_ascii=True, allow_nan=False, sort_keys=True, separators=(",", ":")
    ).encode("ascii")
    check(len(data) <= 3200)
    return data


def request(data):
    check(0 < len(data) <= 1600)
    r = json.loads(data)
    check(type(r) is dict and data == dump(r))
    op = r["op"]
    check(
        short(r["id"])
        and integer(r["ts"], 0, 4102444800)
        and -3 <= time.time() - r["ts"] <= 240
    )
    keys = {"id", "ts", "op"}
    if op in ("plan", "demo"):
        keys.update(["name", "colors", "sizes", "digest"])
        check(label(r["name"]) and sha(r["digest"]))
        cs, sizes = r["colors"], r["sizes"]
        check(
            valid_list(cs, 4)
            and valid_list(sizes, 4)
            and len(sizes) == len(cs) == len(set(cs))
        )
        check(
            all(type(k) is str and re.fullmatch("[A-F0-9]{6}", k) for k in cs)
            and all(integer(n, 284, MAX) and (n - 84) % 50 == 0 for n in sizes)
            and sum(sizes) <= MAX
        )
        if op == "demo":
            check(r["name"] == "test-cube")
    elif op in ("review", "result", "discard"):
        keys.add("ref")
        check(short(r["ref"]))
    elif op == "confirm":
        keys.update(
            ["ref", "plate", "frame", "review_id", "owner_approved", "bed_clear"]
        )
        check(set(r) == keys)
        check(
            short(r["ref"])
            and short(r["review_id"])
            and sha(r["plate"])
            and sha(r["frame"])
        )
        check(
            r["owner_approved"] is True
            and r["bed_clear"] is True
            and -2 <= time.time() - r["ts"] <= 12
        )
    elif op != "capabilities":
        raise ValueError()
    check(set(r) == keys)
    return r


STATES = (
    "BLOCKED",
    "DEMO_ONLY",
    "READY_FOR_REVIEW",
    "REVIEW_IMAGE",
    "DISCARDED",
    "ATTEMPTED",
    "ACCEPTED",
    "UNCERTAIN",
    "CAPABILITIES",
    "QUEUED",
    "REJECTED",
)
REASONS = {
    "BAD_INPUT": "Use one to four valid registered STL meshes in millimeters.",
    "SLICER": "The offline slicer did not produce a verified plate.",
    "PLATE": "Plate settings, toolpath, dimensions or warnings need review.",
    "COLORS": "Requested PLA colors differ from the sliced plate.",
    "SETUP_REQUIRED": "Complete the private camera setup first.",
    "NO_STATUS": "A fresh direct printer report is unavailable.",
    "BUSY": "Printer must be IDLE or FINISH. Never force a start.",
    "ALERT": "An alert, a print error or missing diagnostics blocks the print.",
    "NOZZLE": "The installed nozzle or heater state needs review.",
    "AMS": "Check exact PLA colors and loaded AMS slots.",
    "CAMERA": "A fresh full-size camera photo is required. Check the lens and lighting.",
    "EXPIRED": "Review or plan expired. Check the exact request before preparing another.",
    "CONSUMED": "Already attempted or withdrawn. Check status. Do not retry.",
    "MISMATCH": "The plan, review photo, mapping or printer state changed.",
    "LOCKED": "Physical dispatch is disabled on this computer.",
    "UNKNOWN_SEND": "An earlier submission needs owner reconciliation. Do not retry.",
    "CAPACITY": "Too many pending requests or low disk space. Discard an unused plan.",
    "BUSY_WORKER": "Another A1 request is still being handled.",
    "SENDER": "The approved sender is not ready.",
    "RATE": "Start limit reached. Allow three minutes between attempts and at most four in 24 hours.",
    "BUDGET": "A single agent job is limited to eight hours and 250 g of PLA.",
    "PROGRAM": "Configure the local worker image and review the sender setup.",
    "POLICY": "The sliced commands or profile differ from the approved A1 PLA settings.",
    "COOLING": "Wait until the bed is at or below 45 C and the nozzle at or below 60 C.",
    "NEW_PLAN": "This plan predates the current permission. Request a new plan and approval.",
    "APPROVAL": "The owner must approve this exact plan and the fresh photo must be inspected.",
    "UNAVAILABLE": "Request unavailable. Check status before any further action.",
    "TOWER": "Check prime tower clearance and placement.",
    "INVALID": "Request failed validation.",
    "OK": "OK",
}


def response(data, req):
    header, sep, image = data.partition(b"\n")
    check(len(header) <= 3200 and sep == b"\n" and len(image) <= 393216)
    r = json.loads(header)
    check(
        type(r) is dict
        and header == dump(r)
        and r["id"] == req["id"]
        and short(r["id"])
    )
    check(
        r["state"] in STATES and r["reason"] in REASONS and type(r["enabled"]) is bool
    )
    check(integer(r["ts"], 0, 4102444800) and -3 <= time.time() - r["ts"] <= 25)
    keys = {"id", "state", "reason", "ts", "enabled"}
    if r["state"] == "CAPABILITIES":
        keys.update(["camera_configured", "unresolved"])
        check(
            req["op"] == "capabilities"
            and type(r["camera_configured"]) is bool
            and type(r["unresolved"]) is bool
        )
    if "job" in r:
        keys.add("job")
        job = r["job"]
        check(
            set(job)
            == {
                "name",
                "sha256",
                "bytes",
                "layers",
                "grams",
                "minutes",
                "filaments",
                "profile",
                "mm",
            }
        )
        check(
            label(job["name"])
            and sha(job["sha256"])
            and job["profile"] == "A1 0.6 mm / Textured PEI"
        )
        check(
            integer(job["bytes"], 1, 33554432)
            and integer(job["layers"], 1, 10000)
            and decimal(job["grams"], 0.001, 4000)
            and integer(job["minutes"], 1, 10080)
        )
        check(
            type(job["mm"]) is list
            and len(job["mm"]) == 3
            and all(decimal(n, 0.0001, 256) for n in job["mm"])
        )
        check(valid_list(job["filaments"], 4))
        for f in job["filaments"]:
            check(
                set(f) == {"id", "material", "rgb", "grams"}
                and integer(f["id"], 1, 4)
                and f["material"] == "PLA"
                and re.fullmatch("#[A-F0-9]{6}", f["rgb"])
                and decimal(f["grams"], 0.001, 1000)
            )
    if "ref" in r:
        keys.add("ref")
        check(short(r["ref"]) and r["ref"] == req.get("ref", r["ref"]))
    if r["state"] == "REVIEW_IMAGE":
        keys.update(["frame", "captured", "mapping"])
        if r["enabled"]:
            keys.add("review_id")
            check(short(r["review_id"]))
        check(req["op"] == "review" and sha(r["frame"]) and "job" in r and "ref" in r)
        check(
            integer(r["captured"], 0, 4102444800)
            and -2 <= time.time() - r["captured"] <= 15
        )
        check(
            valid_list(r["mapping"], 4)
            and all(
                type(m) is list and len(m) == 2 and all(integer(n, 1, 4) for n in m)
                for m in r["mapping"]
            )
        )
        check(
            len(image) >= 1024
            and image[:3] == b"\xff\xd8\xff"
            and image[-2:] == b"\xff\xd9"
            and hashlib.sha256(image).hexdigest() == r["frame"]
        )
    else:
        check(not image)
    if r["state"] in ("ACCEPTED", "ATTEMPTED", "UNCERTAIN"):
        check(req["op"] in ("confirm", "result") and "ref" in r)
    if r["state"] == "READY_FOR_REVIEW":
        check(req["op"] in ("plan", "result") and "ref" in r and "job" in r)
    if r["state"] == "DISCARDED":
        check(req["op"] in ("discard", "result") and "ref" in r)
    if r["state"] == "BLOCKED":
        check(r["reason"] != "OK")
    check(keys == set(r))
    return r, image
