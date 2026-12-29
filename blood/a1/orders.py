#!/usr/bin/python3 -IB
"""Private one-plate inbox. Only the camera/status readers and the fixed sender have printer access."""

import contextlib
import datetime
import io
import json
import os
import re
import shutil
import stat
import sys
import tempfile
import time
import uuid
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import clearance
import equipment
import geometry
import local_status
import plate
import protocol as proto
import safety
import slicing

ROOT = equipment.ROOT
FLAG = ROOT / "enabled"
POLICY = b"a1-chat-one-plate-v1\n"
MAX_AGE = 3600
PHOTO_AGE = 45


class Halt(Exception):
    pass


def gate(condition, reason):
    if not condition:
        raise Halt(reason)


def writefile(target, blob):
    fd, t = tempfile.mkstemp(dir=target.parent)
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(blob)
            f.flush()
            os.fsync(f.fileno())
        os.replace(t, target)
        fd = os.open(target.parent, os.O_DIRECTORY | os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
    finally:
        Path(t).unlink(missing_ok=True)


def save(target, x):
    writefile(target, proto.dump(x))


def event(ref, state, job):
    with (ROOT / "results.log").open("a") as f:
        line = dict(
            at=datetime.datetime.now(datetime.timezone.utc).isoformat(
                timespec="seconds"
            ),
            ref=ref,
            state=state,
            sha256=job["sha256"],
            name=job["name"],
        )
        f.write(json.dumps(line) + "\n")
        f.flush()
        os.fsync(f.fileno())


def generation():
    try:
        s = FLAG.lstat()
        if (
            stat.S_ISREG(s.st_mode)
            and s.st_uid == os.getuid()
            and s.st_mode & 0o077 == 0
            and FLAG.read_bytes() == POLICY
            and (HERE / "dispatch.py").is_file()
        ):
            return s.st_mtime_ns
    except OSError:
        pass
    return 0


def enabled():
    return generation() > 0


def policy_check(fn, *args):
    try:
        fn(*args)
    except safety.Rejected as e:
        reason = str(e)
        raise Halt(
            reason if reason in ("BUDGET", "COOLING", "PROGRAM", "CAMERA") else "POLICY"
        ) from None
    except Exception:
        raise Halt("POLICY") from None


def prior_attempts(now, frame):
    path = ROOT / "attempts.json"
    attempts = json.loads(path.read_bytes()) if path.is_file() else []
    gate(
        type(attempts) is list
        and all(
            type(x) is dict
            and type(x["ts"]) is int
            and 0 <= now - x["ts"]
            and proto.sha(x["frame"])
            for x in attempts
        ),
        "LOCKED",
    )
    recent = [x for x in attempts if now - x["ts"] < 86400]
    gate(
        len(recent) < safety.MAX_DAILY
        and all(now - x["ts"] > safety.MIN_INTERVAL for x in recent),
        "RATE",
    )
    gate(all(x["frame"] != frame for x in recent), "CAMERA")
    return recent


def expire_photos():
    for p in ROOT.glob("*.photo"):
        if proto.short(p.stem):
            p.unlink(missing_ok=True)


def configured():
    return equipment.CONFIG.is_file()


def read_status(job):
    gate(configured(), "SETUP_REQUIRED")

    try:
        p = local_status.get()
        gate(p.get("gcode_state") in ("IDLE", "FINISH"), "BUSY")
        gate(
            type(p.get("print_error")) is int
            and p["print_error"] == 0
            and p.get("hms") == [],
            "ALERT",
        )
        gate(
            str(p.get("nozzle_diameter")) == "0.6"
            and p.get("nozzle_type") == "hardened_steel"
            and p.get("bed_target_temper") == p.get("nozzle_target_temper") == 0,
            "NOZZLE",
        )
        mapping = plate.live_check(job, p)
        policy_check(safety.cool, p)
        # Detect a different last job without retaining its identity.
        state = geometry.digest(
            json.dumps(
                [equipment.config()["public_pin"]]
                + [
                    p.get(k)
                    for k in (
                        "gcode_state",
                        "task_id",
                        "subtask_id",
                        "subtask_name",
                        "gcode_file",
                        "start_time",
                        "total_layer_num",
                    )
                ],
                sort_keys=True,
            ).encode()
        )
        return mapping, state
    except Halt:
        raise
    except plate.Blocked:
        raise Halt("AMS")
    except Exception:
        raise Halt("NO_STATUS")


def image():
    try:
        when = int(time.time())
        blob = local_status.photo()
        gate(0 <= time.time() - when <= 15, "CAMERA")
        safety.camera_frame(blob)
        return blob, when
    except Exception:
        raise Halt("CAMERA")


def slice_now(request, data):
    gate(
        geometry.digest(data) == request["digest"]
        and len(data) == sum(request["sizes"]),
        "BAD_INPUT",
    )
    parts = []
    offset = 0
    for size in request["sizes"]:
        parts.append(data[offset : offset + size])
        offset += size
    try:
        dims = geometry.check_parts(parts)
    except Exception:
        raise Halt("BAD_INPUT")
    colors = request["colors"]
    gate(slicing.configured(), "PROGRAM")
    fil = "|".join("Bambu PLA Basic @BBL A1#" + c for c in colors)
    with tempfile.TemporaryDirectory(prefix="work-", dir=ROOT) as folder:
        root = Path(folder)
        files = []
        for i, p in enumerate(parts):
            fn = f"part{i}.stl"
            (root / fn).write_bytes(p)
            files.append(fn)
        before = root / "sliced/job.3mf"
        after = root / "job.gcode.3mf"
        gate(slicing.run(root, fil, files), "SLICER")
        from worker.studio_file import prepare

        try:
            with contextlib.redirect_stdout(io.StringIO()):
                prepare(before, after)
        except Exception:
            raise Halt("PLATE")
        try:
            data = plate.read_file(after)
            job = plate.inspect(data, request["name"])
            with zipfile.ZipFile(before) as a, zipfile.ZipFile(io.BytesIO(data)) as b:
                g = b.read(plate.GCODE)
                gate(g == a.read(plate.GCODE), "PLATE")
                top = max(
                    float(v) for v in re.findall(rb"^; Z_HEIGHT: ([0-9.]+)", g, re.M)
                )
                gate(abs(top - dims[2]) <= 0.5, "PLATE")
            gate(
                sorted((f["id"], f["rgb"]) for f in job["filaments"])
                == [(i + 1, "#" + c) for i, c in enumerate(colors)],
                "COLORS",
            )
        except Halt:
            raise
        except Exception:
            raise Halt("PLATE")
        try:
            clearance.verify(g, len(parts) > 1)
        except Exception:
            raise Halt("TOWER")
        job["mm"] = dims
        policy_check(safety.verify_output, job, data)
        return job, data


def prune(now):
    # Only our own generated plate files. Retain the small attempt journal.
    for p in ROOT.iterdir():
        if not p.is_file() or p.is_symlink():
            continue
        if re.fullmatch(r"[0-9a-f]{32}\.(?:json|3mf|photo)", p.name):
            limit = MAX_AGE + 300 if p.suffix != ".photo" else PHOTO_AGE + 30
            if now - p.stat().st_mtime > limit:
                p.unlink(missing_ok=True)


def reply(req, state, reason="OK", photo=b"", **extra):
    r = dict(
        id=req["id"],
        state=state,
        reason=reason,
        enabled=enabled(),
        ts=int(time.time()),
        **extra,
    )
    return proto.dump(r) + b"\n" + photo


def perform(req, data):
    now = time.time()
    op = req["op"]
    if op == "capabilities":
        return reply(
            req,
            "CAPABILITIES",
            camera_configured=configured(),
            unresolved=(ROOT / "unresolved.json").exists(),
        )
    if op in ("plan", "demo"):
        prune(now)
        gate(
            len(list(ROOT.glob("*.3mf"))) < 8
            and shutil.disk_usage(ROOT).free >= 700 * 1024 * 1024,
            "CAPACITY",
        )
        job, body = slice_now(req, data)
        if op == "demo":
            return reply(req, "DEMO_ONLY", job=job)
        expire_photos()
        ref = uuid.uuid4().hex
        writefile(ROOT / (ref + ".3mf"), body)
        save(
            ROOT / (ref + ".json"),
            dict(job=job, created=int(time.time()), generation=generation()),
        )
        event(ref, "PREPARED", job)
        return reply(req, "READY_FOR_REVIEW", ref=ref, job=job)
    gate(op in ("review", "confirm", "result", "discard"), "LOCKED")
    ref = req["ref"]
    gate(proto.short(ref), "INVALID")
    ticket = ROOT / (ref + ".json")
    path = ROOT / (ref + ".3mf")
    review = ROOT / (ref + ".photo")
    used = ROOT / (ref + ".spent")
    if used.exists():
        gate(op == "result", "CONSUMED")
        return reply(req, json.loads(used.read_bytes())["state"], ref=ref)
    pending = ROOT / "unresolved.json"
    if pending.is_file() and json.loads(pending.read_bytes()).get("ref") == ref:
        gate(op == "result", "UNKNOWN_SEND")
        return reply(req, "UNCERTAIN", ref=ref)
    gate(ticket.is_file() and path.is_file(), "EXPIRED")
    saved = json.loads(ticket.read_bytes())
    job = saved["job"]
    if op == "discard":
        save(used, dict(state="DISCARDED"))
        event(ref, "DISCARDED", job)
        for p in (path, ticket, review):
            p.unlink(missing_ok=True)
        return reply(req, "DISCARDED", ref=ref)
    gate(0 <= now - saved["created"] < MAX_AGE, "EXPIRED")
    body = plate.read_file(path)
    gate(geometry.digest(body) == job["sha256"], "MISMATCH")
    if op == "result":
        return reply(req, "READY_FOR_REVIEW", ref=ref, job=job)
    epoch = generation()
    if epoch:
        gate(saved.get("generation") == epoch, "NEW_PLAN")
    if op == "review":
        expire_photos()
        gate(not (ROOT / "unresolved.json").exists(), "UNKNOWN_SEND")
        policy_check(safety.budget, job)
        mapping, state = read_status(job)
        photo, captured = image()
        digest = geometry.digest(photo)
        fields = {}
        if epoch:
            prior_attempts(time.time(), digest)
            fields["review_id"] = uuid.uuid4().hex
            save(
                review,
                dict(
                    frame=digest,
                    plate=job["sha256"],
                    captured=captured,
                    mapping=mapping,
                    state=state,
                    generation=epoch,
                    **fields,
                ),
            )
        return reply(
            req,
            "REVIEW_IMAGE",
            photo=photo,
            ref=ref,
            job=job,
            mapping=mapping,
            frame=digest,
            captured=captured,
            **fields,
        )
    gate(op == "confirm" and epoch, "LOCKED")
    gate(req.get("owner_approved") is True and req.get("bed_clear") is True, "APPROVAL")
    gate(-2 <= now - req["ts"] <= 12, "EXPIRED")
    gate(not (ROOT / "unresolved.json").exists(), "UNKNOWN_SEND")
    gate(review.is_file(), "EXPIRED")
    receipt = json.loads(review.read_bytes())
    gate(
        req["review_id"] == receipt["review_id"]
        and receipt["generation"] == epoch
        and req["frame"] == receipt["frame"]
        and req["plate"] == job["sha256"] == receipt["plate"],
        "MISMATCH",
    )
    gate(0 <= now - receipt["captured"] <= PHOTO_AGE, "EXPIRED")
    # No re-use of a review after any attempt at physical submission.
    review.unlink()
    policy_check(safety.verify_output, job, body)
    from dispatch import send_once, verify

    gate(verify(), "SENDER")
    mapping, state = read_status(job)
    gate(mapping == receipt["mapping"] and state == receipt["state"], "MISMATCH")
    now = time.time()
    gate(
        0 <= now - receipt["captured"] <= PHOTO_AGE
        and 0 <= now - saved["created"] < MAX_AGE,
        "EXPIRED",
    )
    gate(epoch == generation(), "LOCKED")
    recent = prior_attempts(now, receipt["frame"])
    # Persist the no-retry decision *before* calling the sender. A crash stays blocked.
    save(ROOT / "unresolved.json", dict(ref=ref, plate=job["sha256"], ts=int(now)))
    save(used, dict(state="ATTEMPTED"))
    save(
        ROOT / "attempts.json",
        recent + [dict(ref=ref, ts=int(now), frame=receipt["frame"])],
    )
    event(ref, "ATTEMPTED", job)
    try:
        gate(
            epoch == generation()
            and 0 <= time.time() - receipt["captured"] <= PHOTO_AGE,
            "LOCKED",
        )
        outcome = send_once(body, ref, job, mapping)
    except Exception:
        outcome = "UNCERTAIN"
    if outcome != "ACCEPTED":
        outcome = "UNCERTAIN"
    save(used, dict(state=outcome))
    event(ref, outcome, job)
    if outcome == "ACCEPTED":
        (ROOT / "unresolved.json").unlink()
    path.unlink(missing_ok=True)
    ticket.unlink(missing_ok=True)
    return reply(req, outcome, ref=ref)


def handle(req, data=b""):
    try:
        return perform(req, data)
    except Halt as e:
        return reply(req, "BLOCKED", str(e))
    except Exception:
        return reply(req, "BLOCKED", "UNAVAILABLE")
