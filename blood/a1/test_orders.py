import json
import struct
import sys
import tempfile
import time
import types
import unittest
import uuid
from pathlib import Path
from unittest.mock import MagicMock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import client
import geometry as geo
import orders as o
import plate
import protocol as p
import safety


class Tests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.path = Path(self.dir.name)
        self.patch(patch.object(o, "ROOT", self.path))
        self.epoch = self.patch(patch.object(o, "generation", return_value=5))
        self.verify = self.patch(patch.object(safety, "verify_output"))
        self.fake = types.SimpleNamespace(
            send_once=MagicMock(return_value="ACCEPTED"), verify=lambda: True
        )
        self.patch(patch.dict(sys.modules, {"dispatch": self.fake}))
        self.data = b"not printer data"
        self.job = {
            "name": "example",
            "sha256": geo.digest(self.data),
            "bytes": len(self.data),
            "profile": plate.SAFE,
            "layers": 20,
            "mm": [10, 10, 5],
            "grams": 1.21,
            "minutes": 8,
            "filaments": [
                {"id": 1, "rgb": "#FFFFFF", "material": "PLA", "grams": 1.21}
            ],
        }
        self.report = {
            "gcode_state": "IDLE",
            "print_error": 0,
            "hms": [],
            "nozzle_diameter": "0.6",
            "nozzle_type": "hardened_steel",
            "nozzle_target_temper": 0,
            "bed_target_temper": 0,
            "ams": {
                "ams": [
                    {
                        "id": "0",
                        "tray": [
                            {"id": str(i), "tray_type": "PLA", "tray_color": rgb + "FF"}
                            for i, rgb in enumerate(p.RGB[:4])
                        ],
                    }
                ]
            },
        }
        self.patch(patch.object(o, "slice_now", return_value=(self.job, self.data)))
        self.live = self.patch(
            patch.object(o, "read_status", return_value=([[1, 1]], "fixture"))
        )
        self.patch(
            patch.object(
                o,
                "image",
                return_value=(
                    b"\xff\xd8\xff" + b"fake" * 400 + b"\xff\xd9",
                    int(time.time()),
                ),
            )
        )
        self.plan, self.body = client.make(["demo"])
        self.plan.update(op="plan", name="example")

    def patch(self, x):
        self.addCleanup(x.stop)
        return x.start()

    def req(self, op, **kwargs):
        return dict(id=uuid.uuid4().hex, ts=int(time.time()), op=op, **kwargs)

    def new(self):
        r = p.response(o.handle(self.plan, self.body), self.plan)[0]
        self.assertEqual(r["state"], "READY_FOR_REVIEW")
        return r["ref"]

    def review(self):
        ref = self.new()
        q = self.req("review", ref=ref)
        r, photo = p.response(o.perform(q, b""), q)
        return self.req(
            "confirm",
            ref=ref,
            frame=r["frame"],
            plate=self.job["sha256"],
            review_id=r["review_id"],
            owner_approved=True,
            bed_clear=True,
        )

    def test_synthetic(self):
        q, b = client.make(["demo"])
        self.assertEqual(p.response(o.handle(q, b), q)[0]["state"], "DEMO_ONLY")
        self.assertFalse(list(self.path.iterdir()))
        self.fake.send_once.assert_not_called()

    def test_no_start_commands(self):
        for cmd in (
            "start",
            "confirm",
            "approve",
            "print",
            "pause",
            "stop",
            "send",
            "resume",
            "retry",
            "upload",
            "--force",
            "unblock",
        ):
            with self.assertRaises(ValueError):
                p.request(p.dump(self.req(cmd)))
            with self.assertRaises(ValueError):
                client.make([cmd])
        with self.assertRaises(ValueError):
            p.request(p.dump(dict(self.plan, command="print")))
        self.fake.send_once.assert_not_called()

    def test_no_bare_relay_approval(self):
        q = self.review()
        self.assertEqual(p.request(p.dump(q)), q)
        for key in ["bed_clear", "owner_approved"]:
            bad = dict(q, **{key: False})
            self.assertEqual(
                json.loads(o.handle(bad).splitlines()[0])["reason"], "APPROVAL"
            )
            with self.assertRaises(ValueError):
                p.request(p.dump(bad))
            with self.assertRaises(ValueError):
                p.request(p.dump(dict(q, **{key: 1})))
        for change in (
            dict(op="send"),
            dict(ts=int(time.time()) - 14),
            dict(force=True),
            dict(ref="../outside"),
            dict(review_id="ok"),
            dict(frame=""),
            dict(plate=""),
        ):
            with self.assertRaises(ValueError):
                p.request(p.dump(dict(q, **change)))
        self.fake.send_once.assert_not_called()

    def test_agent_photo_does_not_authorize(self):
        self.epoch.return_value = 0
        ref = self.new()
        q = self.req("review", ref=ref)
        r, photo = p.response(o.handle(q), q)
        self.assertTrue(photo)
        self.assertFalse((self.path / (ref + ".photo")).exists())
        self.fake.send_once.assert_not_called()

    def test_replay(self):
        q = self.review()
        self.assertEqual(p.response(o.perform(q, b""), q)[0]["state"], "ACCEPTED")
        with self.assertRaisesRegex(o.Halt, "CONSUMED"):
            o.perform(q, b"")
        self.fake.send_once.assert_called_once()

    def test_rejection(self):
        q = self.review()
        with self.assertRaisesRegex(o.Halt, "MISMATCH"):
            o.perform(dict(q, plate="1" * 64), b"")
        with self.assertRaisesRegex(o.Halt, "MISMATCH"):
            o.perform(dict(q, frame="1" * 64), b"")
        with self.assertRaisesRegex(o.Halt, "MISMATCH"):
            o.perform(dict(q, review_id="0" * 32), b"")
        (self.path / (q["ref"] + ".3mf")).write_bytes(b"new bytes")
        with self.assertRaisesRegex(o.Halt, "MISMATCH"):
            o.perform(q, b"")
        self.fake.send_once.assert_not_called()

    def test_disabled(self):
        q = self.review()
        self.epoch.return_value = 0
        with self.assertRaisesRegex(o.Halt, "LOCKED"):
            o.perform(q, b"")
        self.epoch.return_value = 6
        with self.assertRaisesRegex(o.Halt, "NEW_PLAN"):
            o.perform(q, b"")
        self.fake.send_once.assert_not_called()

    def test_stale(self):
        q = self.review()
        with (
            patch.object(o.time, "time", return_value=time.time() + 46),
            self.assertRaisesRegex(o.Halt, "EXPIRED"),
        ):
            o.perform(dict(q, ts=int(time.time())), b"")
        self.fake.send_once.assert_not_called()

    def test_changed_mapping(self):
        q = self.review()
        self.live.return_value = ([[1, 4]], "fixture")
        with self.assertRaisesRegex(o.Halt, "MISMATCH"):
            o.perform(q, b"")
        self.fake.send_once.assert_not_called()

    def test_conflicting_job(self):
        q = self.review()
        self.live.return_value = ([[1, 1]], "another")
        with self.assertRaisesRegex(o.Halt, "MISMATCH"):
            o.perform(q, b"")
        self.fake.send_once.assert_not_called()

    def test_lost_response(self):
        q = self.review()
        self.fake.send_once.side_effect = TimeoutError()
        self.assertEqual(p.response(o.perform(q, b""), q)[0]["state"], "UNCERTAIN")
        q2 = self.req("review", ref=self.new())
        with self.assertRaisesRegex(o.Halt, "UNKNOWN_SEND"):
            o.perform(q2, b"")
        self.fake.send_once.assert_called_once()

    def test_discard(self):
        ref = self.new()
        d = self.req("discard", ref=ref)
        self.assertEqual(p.response(o.handle(d), d)[0]["state"], "DISCARDED")
        self.assertFalse((self.path / (ref + ".3mf")).exists())
        self.assertEqual(
            json.loads(o.handle(self.req("review", ref=ref)).splitlines()[0])["reason"],
            "CONSUMED",
        )

    def test_busy_or_errors(self):
        self.assertEqual(plate.live_check(self.job, self.report), [[1, 1]])
        for key, value in [
            ("gcode_state", state)
            for state in [
                "FAILED",
                "RUNNING",
                "PAUSE",
                "UNKNOWN",
                "OFFLINE",
                "PREPARE",
                "SLICING",
            ]
        ] + [
            ("hms", None),
            ("hms", [{}]),
            ("print_error", None),
            ("print_error", True),
            ("print_error", 12),
            ("ams", {}),
            ("nozzle_diameter", "0.4"),
            ("bed_target_temper", 65),
            ("nozzle_target_temper", 220),
        ]:
            with self.assertRaises(plate.Blocked):
                plate.live_check(self.job, dict(self.report, **{key: value}))
        self.report["ams"]["ams"][0]["tray"][1]["tray_color"] = "FFFFFFFF"
        with self.assertRaises(plate.Blocked):
            plate.live_check(self.job, self.report)

    def test_geometry(self):
        b = geo.box()
        self.assertEqual(geo.check_parts([b]), [16, 16, 5])
        for blob in [
            b"G28",
            b[:-1],
            b"80" + b[2:],
            b[:96] + struct.pack("<f", float("nan")) + b[100:],
            geo.box(300),
        ]:
            with self.assertRaises(Exception):
                geo.check_parts([blob])
        for name in ("../bad", "bad;", "x/y", "-opt", "x" * 60):
            with self.assertRaises(ValueError):
                p.request(p.dump(dict(self.plan, name=name)))

    def test_wrong_format(self):
        for change in (
            {"ts": int(time.time()) - 600},
            {"name": "wrong/name"},
            {"digest": "zzzz"},
            {"sizes": [0]},
            {"sizes": [999999999]},
            {"colors": ["ff0000"]},
            {"extra": "dangerous"},
        ):
            with self.assertRaises(ValueError):
                p.request(p.dump(dict(self.plan, **change)))

    def test_end_to_end_no_real_sender(self):
        clientdir = self.path / "agent"
        clientdir.mkdir()
        msg = clientdir / "current.json"
        image = clientdir / "review.jpg"
        self.patch(patch.object(client, "REPLY", msg))
        self.patch(patch.object(client, "PHOTO", image))
        ref = self.new()
        review = self.req("review", ref=ref)
        receipt, pic = p.response(o.handle(review), review)
        image.write_bytes(pic)
        msg.write_bytes(p.dump(receipt))
        row = client.present(receipt)
        self.assertTrue(row["can_request_start"])
        token = row["review_id"]
        args = ["confirm", ref, token, "--owner-approved", "--bed-clear"]
        for bad in (
            args[:3],
            args[:4],
            args + ["--force"],
            ["confirm", "0" * 32] + args[2:],
            ["confirm", ref, "0" * 32] + args[3:],
        ):
            with self.assertRaises(ValueError):
                client.make(bad)
        image.write_bytes(b"another")
        with self.assertRaises(ValueError):
            client.make(args)
        image.write_bytes(pic)
        req, body = client.make(args)
        self.assertEqual(body, b"")
        self.fake.send_once.assert_not_called()

        def fake_send(data, job_ref, job, mapping):
            self.assertTrue((self.path / "unresolved.json").exists())
            self.assertEqual(
                json.loads((self.path / (ref + ".spent")).read_bytes())["state"],
                "ATTEMPTED",
            )
            self.assertEqual((data, job_ref, job), (self.data, ref, self.job))
            return "ACCEPTED"

        self.fake.send_once.side_effect = fake_send
        self.assertEqual(p.response(o.handle(req), req)[0]["state"], "ACCEPTED")
        self.assertFalse((self.path / "unresolved.json").exists())
        check = self.req("result", ref=ref)
        self.assertEqual(p.response(o.handle(check), check)[0]["state"], "ACCEPTED")
        self.assertEqual(p.response(o.handle(req), req)[0]["reason"], "CONSUMED")
        self.fake.send_once.assert_called_once()

    def test_crossed_reviews(self):
        r1 = self.review()
        q = self.req("review", ref=r1["ref"])
        r2 = p.response(o.handle(q), q)[0]
        with self.assertRaisesRegex(o.Halt, "MISMATCH"):
            o.perform(r1, b"")
        self.new()
        with self.assertRaisesRegex(o.Halt, "EXPIRED"):
            o.perform(dict(r1, review_id=r2["review_id"]), b"")
        self.fake.send_once.assert_not_called()

    def test_off_during_final_check(self):
        request = self.review()

        def stop(*args):
            self.epoch.return_value = 0
            return [[1, 1]], "fixture"

        self.live.side_effect = stop
        with self.assertRaisesRegex(o.Halt, "LOCKED"):
            o.perform(request, b"")
        self.fake.send_once.assert_not_called()

    def test_budget_change(self):
        for key, val in [
            ("grams", 250.01),
            ("minutes", 481),
            ("grams", -1),
            ("minutes", 0),
        ]:
            with self.assertRaises(safety.Rejected):
                safety.budget(dict(self.job, **{key: val}))
        safety.budget(dict(self.job, grams=250, minutes=480))
        request = self.review()
        self.verify.side_effect = safety.Rejected("TEMPLATE")
        with self.assertRaisesRegex(o.Halt, "POLICY"):
            o.perform(request, b"")
        self.fake.send_once.assert_not_called()

    def test_daily_limit(self):
        now = int(time.time())
        four = [dict(ts=now - j * 900, frame="e" * 64) for j in range(1, 5)]
        o.save(self.path / "attempts.json", four)
        with self.assertRaisesRegex(o.Halt, "RATE"):
            o.prior_attempts(now, "f" * 64)
        self.assertEqual(o.prior_attempts(now + 86400, "e" * 64), [])
        o.save(self.path / "attempts.json", four[:1])
        with self.assertRaisesRegex(o.Halt, "CAMERA"):
            o.prior_attempts(now, "e" * 64)
        with self.assertRaisesRegex(o.Halt, "RATE"):
            o.prior_attempts(now - 750, "c" * 64)
        with self.assertRaisesRegex(o.Halt, "LOCKED"):
            o.prior_attempts(now - 1100, "c" * 64)

    def test_interrupted_before_call(self):
        q = self.review()
        ref = q["ref"]
        o.save(self.path / "unresolved.json", dict(ref=ref))
        with self.assertRaisesRegex(o.Halt, "UNKNOWN_SEND"):
            o.perform(q, b"")
        with self.assertRaisesRegex(o.Halt, "UNKNOWN_SEND"):
            o.perform(self.req("discard", ref=ref), b"")
        check = self.req("result", ref=ref)
        self.assertEqual(p.response(o.handle(check), check)[0]["state"], "UNCERTAIN")
        self.fake.send_once.assert_not_called()

    def test_no_unsafe_commands(self):
        good = b"M104 S220\nM190 S65\nM109 S240\nM109 S220 H300\nG1 X123.5 Y50 E.1 F1000\nM104 S0\nM140 S0\n"
        safety.commands(good)
        for line in [
            b"M104 S241",
            b"M104 S220 S290",
            b"M109 S270",
            b"M140 S90",
            b"M190 S80",
            b"M141 S50",
            b"M620.1 E F523.843 T300",
            b"M620.10 A1 F523.843 L107 H0.6 T260",
            b"M220 S200",
            b"M221 S150",
            b"M17 X8",
            b"M412 S0",
            b"M104S280",
            b"M104 S220;hi\rM104 S280",
            b"G1 X100 M104 S260",
            b"G1 X900",
            b"G1 X10 X20",
            b"G1 F43000",
            b"G1 E900",
            b"G4 S900",
            b"M999",
            b"T10",
            b"M104 S220\x00",
        ]:
            with self.subTest(line=line), self.assertRaises(safety.Rejected):
                safety.commands(line + b"\n" + good)
        for data in (good[:-9], good + b"M104 S220\n", b"", good + b"M140 S65"):
            with self.assertRaises(safety.Rejected):
                safety.commands(data)

    def test_camera_structure(self):
        for frame in (
            b"",
            b"\xff\xd8\xff" + b"bad" * 12000 + b"\xff\xd9",
            b"\xff\xd8\xff\xda\x00\x02" + b"x" * 42000 + b"\xff\xd9",
        ):
            with self.assertRaises(safety.Rejected):
                safety.camera_frame(frame)

    def test_actual_heaters(self):
        for value in [0, -1, True, None, 61, "45", float("nan"), float("inf")]:
            with self.assertRaises(safety.Rejected):
                safety.cool(dict(nozzle_temper=value, bed_temper=25))
        with self.assertRaises(safety.Rejected):
            safety.cool(dict(nozzle_temper=25, bed_temper=46))
        safety.cool(dict(nozzle_temper=60, bed_temper=45))

    def test_age_during_preflight(self):
        q = self.review()
        receipt = self.path / (q["ref"] + ".photo")
        v = json.loads(receipt.read_bytes())
        v["captured"] = int(time.time()) - 44
        o.save(receipt, v)
        now = time.time()
        with (
            patch.object(o.time, "time", side_effect=[now, now + 5]),
            self.assertRaisesRegex(o.Halt, "EXPIRED"),
        ):
            o.perform(q, b"")
        self.fake.send_once.assert_not_called()

    def test_sender_changed(self):
        q = self.review()
        self.fake.verify = lambda: False
        with self.assertRaisesRegex(o.Halt, "SENDER"):
            o.perform(q, b"")
        with self.assertRaisesRegex(o.Halt, "EXPIRED"):
            o.perform(q, b"")
        self.fake.send_once.assert_not_called()

    def test_operating_state_after_photo(self):
        q = self.review()
        self.live.side_effect = o.Halt("BUSY")
        with self.assertRaisesRegex(o.Halt, "BUSY"):
            o.perform(q, b"")
        self.fake.send_once.assert_not_called()

    def test_no_old_or_deactivated_plans(self):
        self.epoch.return_value = 0
        ref = self.new()
        self.epoch.return_value = 6
        with self.assertRaisesRegex(o.Halt, "NEW_PLAN"):
            o.perform(self.req("review", ref=ref), b"")
        self.fake.send_once.assert_not_called()
