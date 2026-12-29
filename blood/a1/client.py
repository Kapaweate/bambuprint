#!/usr/bin/python3 -IB
"""A private plate request. Chat approval is attested by the trusted agent."""

import hashlib
import json
import re
import sys
import time
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import geometry
import orders
import plate
import protocol as proto

ROOT = orders.ROOT
REPLY = ROOT / "current.json"
PHOTO = ROOT / "review.jpg"
HELP = """a1 plan NAME COLOR FILE.stl [COLOR FILE.stl ...] [--json]
a1 review REF [--json]      Direct checks and a fresh photo
a1 result REF [--json]      Read back the job or submission state
a1 discard REF [--json]     Withdraw one prepared plate
a1 demo [--json]            Offline sample, never eligible for submission
a1 capabilities [--json]    Check local setup
a1 confirm REF REVIEW_ID --owner-approved --bed-clear [--json]
  Only after explicit owner approval of this exact plan in chat and visual
  inspection of the current review photo. Expires in 45 seconds. Never retry.
Use one to four aligned STL meshes in mm. Colors can be white, green, brown,
red, black, blue, yellow or six RGB hex digits. Only the owner can approve a print in chat.
Limits apply on this computer. No raw G-code, override, cancel or retry.
"""


def make(args):
    op = args[0]
    r = {"op": op, "id": uuid.uuid4().hex, "ts": int(time.time())}
    payload = b""
    if op in ("plan", "demo"):
        if op == "demo":
            proto.check(len(args) == 1)
            parts = [geometry.box()]
            colors = ["FFFFFF"]
            name = "test-cube"
        else:
            proto.check(4 <= len(args) <= 10 and len(args) % 2 == 0)
            parts = []
            colors = []
            name = args[1]
            proto.check(proto.label(name))
            for key, path in zip(args[2::2], args[3::2]):
                rgb = geometry.COLORS.get(key.lower(), key.upper())
                proto.check(
                    re.fullmatch("[0-9A-F]{6}", rgb)
                    and rgb not in colors
                    and path.lower().endswith(".stl")
                )
                parts.append(geometry.normalized(plate.read_file(path)))
                colors.append(rgb)
                proto.check(sum(map(len, parts)) <= proto.MAX)
        geometry.check_parts(parts)
        payload = b"".join(parts)
        r.update(
            name=name,
            colors=colors,
            digest=geometry.digest(payload),
            sizes=list(map(len, parts)),
        )
    elif op in ("review", "result", "discard"):
        proto.check(len(args) == 2 and proto.short(args[1]))
        r["ref"] = args[1]
    elif op == "confirm":
        proto.check(
            len(args) == 5
            and proto.short(args[1])
            and proto.short(args[2])
            and args[3:] == ["--owner-approved", "--bed-clear"]
        )
        current = json.loads(REPLY.read_bytes())
        proto.check(
            current["state"] == "REVIEW_IMAGE"
            and current["enabled"] is True
            and current["ref"] == args[1]
            and current["review_id"] == args[2]
            and 0 <= time.time() - current["captured"] <= 45
            and hashlib.sha256(PHOTO.read_bytes()).hexdigest() == current["frame"]
        )
        r.update(
            ref=args[1],
            review_id=args[2],
            frame=current["frame"],
            plate=current["job"]["sha256"],
            owner_approved=True,
            bed_clear=True,
        )
    else:
        proto.check(args == ["capabilities"])
    proto.request(proto.dump(r))
    return r, payload


def request(r, data):
    verified = proto.request(proto.dump(r))
    result, photo = proto.response(orders.handle(verified, data), verified)
    if photo:
        orders.writefile(PHOTO, photo)
        orders.writefile(REPLY, proto.dump(result))
    return result


def present(r):
    result = dict(
        state=r["state"],
        can_start=False,
        plate_clear=None,
        owner_approval_required=True,
        message=proto.REASONS[r["reason"]],
        chat_start_enabled=bool(r["enabled"]),
    )
    for k in ("job", "ref", "mapping", "captured", "review_id"):
        if k in r:
            result[k] = r[k]
    if r["state"] == "CAPABILITIES":
        result["message"] = (
            "One attempt per approved plate. Fresh review, explicit owner approval and bed inspection required."
            if r["enabled"]
            else "Preparation and review only. Starts disabled."
        )
        result["camera_configured"] = r["camera_configured"]
        result["unresolved"] = r["unresolved"]
        if r["enabled"] and not r["camera_configured"]:
            result["message"] = (
                "Chat approvals enabled. Starts blocked until private camera and LAN setup."
            )
        if r["unresolved"]:
            result["message"] = (
                "A previous attempt is unresolved. Check the printer with the owner. Never retry."
            )
        result["limits"] = dict(
            minutes=480, grams=250, attempts_per_24h=4, review_seconds=45
        )
    if r["state"] == "REVIEW_IMAGE":
        result["image"] = str(PHOTO)
        result["expires_at"] = r["captured"] + 45
        result["can_request_start"] = bool(r["enabled"])
        result["message"] = (
            "Inspect the fresh photo immediately. Only request one start after the owner approved this exact plate and the entire bed appears clear. Stop if uncertain."
        )
    if r["state"] == "DEMO_ONLY":
        result["message"] = "Offline sample only. No submission or pending job."
    if r["state"] == "READY_FOR_REVIEW":
        result["message"] = (
            "Prepared for one hour. No print sent. Review this exact reference."
        )
    if r["state"] in ("UNCERTAIN", "ATTEMPTED"):
        result["message"] = "Do not repeat. Verify status and contact the owner."
    if r["state"] == "ACCEPTED":
        result["message"] = (
            "Sender accepted. Check printer status to confirm the start. Do not retry."
        )
    return result


def main(args):
    js = args[-1:] == ["--json"]
    if js:
        args = args[:-1]
    if not args or args in (["--help"], ["-h"]):
        print(HELP)
        return 0
    try:
        req, data = make(args)
    except Exception:
        if js:
            print(
                json.dumps(
                    dict(
                        state="INVALID",
                        can_start=False,
                        plate_clear=None,
                        message="No request made. A confirmation requires the latest review for this exact plate, both attestations and a current photo."
                        if args[0] == "confirm"
                        else "Invalid request. See a1 --help.",
                    )
                )
            )
        else:
            print(HELP, file=sys.stderr)
        return 2
    try:
        out = present(request(req, data))
    except Exception as e:
        out = dict(
            state="UNAVAILABLE",
            can_start=False,
            plate_clear=None,
            message="No verified response. Do not retry. Check this exact result and the printer status."
            if args[0] == "confirm"
            else (
                "Another request is pending."
                if isinstance(e, BlockingIOError)
                else "No verified response. Do not assume the request succeeded."
            ),
        )
    if js:
        print(json.dumps(out, separators=(",", ":")))
    else:
        print("A1   ·   " + out["state"])
        if "job" in out:
            j = out["job"]
            print(
                f"{j['name']}   ·   {j['mm']} mm   ·   {j['layers']} layers   ·   {j['grams']} g   ·   ~{j['minutes']} min"
            )
            print("  ".join(f"PLA {f['rgb']} {f['grams']}g" for f in j["filaments"]))
        for key in ("message", "ref", "image", "review_id"):
            if key in out:
                print(out[key] if key == "message" else key + "  " + out[key])
    return (
        1
        if out["state"]
        in ("BLOCKED", "UNAVAILABLE", "ATTEMPTED", "UNCERTAIN", "REJECTED")
        else 0
    )
