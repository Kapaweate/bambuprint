"""Metadata checks for trusted pre-sliced A1 plates. Never extract files or send commands."""

import hashlib
import io
import json
import math
import os
import re
import stat
import xml.etree.ElementTree as ET
from decimal import Decimal
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile

MAX_FILE = 32 * 1024 * 1024
MAX_GCODE = 100 * 1024 * 1024
GCODE = "Metadata/plate_1.gcode"
PROFILE = "Metadata/project_settings.config"
SUMMARY = "Metadata/slice_info.config"
MODEL = "Metadata/model_settings.config"
NAME = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9_-]{0,47}")
SAFE = "A1 0.6 mm / Textured PEI"


class Blocked(Exception):
    """Only fixed, non-private messages are emitted by this module."""


def require(condition, reason):
    if not condition:
        raise Blocked(reason)


def read_file(path):
    with os.fdopen(
        os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW), "rb"
    ) as f:
        st = os.fstat(f.fileno())
        require(
            stat.S_ISREG(st.st_mode) and 0 < st.st_size <= MAX_FILE,
            "Use a regular plate file up to 32 MiB.",
        )
        data = f.read(MAX_FILE + 1)
        require(len(data) == st.st_size, "The plate changed during review.")
        return data


def xml(data):
    require(
        len(data) <= 2 * 1024 * 1024 and not re.search(rb"<!|\x00", data),
        "Unexpected XML metadata.",
    )
    return ET.fromstring(data)


def unique(entries):
    d = {}
    for k, v in entries:
        require(isinstance(k, str) and k not in d, "Duplicate metadata.")
        d[k] = v
    return d


def realnum(value, limit):
    require(
        isinstance(value, str) and re.fullmatch(r"[0-9]{1,6}(?:\.[0-9]{1,6})?", value),
        "Invalid amount.",
    )
    x = Decimal(value)
    require(0 < x <= limit, "Value outside supported limits.")
    return x


def unpack(data, name):
    require(
        NAME.fullmatch(name) and 1 <= len(data) <= MAX_FILE,
        "Use a short plate name with letters, numbers, dashes or underscores.",
    )
    with ZipFile(io.BytesIO(data)) as z:
        files = z.infolist()
        require(
            1 <= len(files) <= 120
            and sum(f.file_size for f in files) <= MAX_GCODE + 20 * 1024 * 1024,
            "Unexpected archive size.",
        )
        names = set()
        for f in files:
            n = f.filename
            require(
                f.orig_filename == n
                and len(n) <= 192
                and not n.startswith("/")
                and not any(x in n for x in ("..", ":", "\\"))
                and n.casefold() not in names
                and not f.flag_bits & 1
                and f.compress_type in (ZIP_STORED, ZIP_DEFLATED)
                and not stat.S_ISLNK(f.external_attr >> 16),
                "Unsupported archive entry.",
            )
            names.add(n.casefold())
            require(
                f.file_size <= (MAX_GCODE if n == GCODE else 4 * 1024 * 1024),
                "Plate metadata too large.",
            )
        require(
            [f.filename for f in files if f.filename.lower().endswith(".gcode")]
            == [GCODE],
            "Exactly one sliced plate required.",
        )
        require(z.testzip() is None, "Plate archive checksum failed.")
        profile = json.loads(z.read(PROFILE), object_pairs_hook=unique)
        require(
            profile.get("printer_model") == "Bambu Lab A1"
            and profile.get("nozzle_diameter") == ["0.6"]
            and profile.get("curr_bed_type") == "Textured PEI Plate",
            "Expected A1, 0.6 mm and textured PEI.",
        )
        info = xml(z.read(SUMMARY))
        plates = info.findall("plate")
        require(len(plates) == 1, "Expected a single plate summary.")
        plate = plates[0]
        meta = unique((x.get("key"), x.get("value")) for x in plate.findall("metadata"))
        require(
            meta.get("index") == "1"
            and meta.get("printer_model_id") in ("N2S", "")
            and meta.get("nozzle_diameters") == "0.6"
            and meta.get("outside") in ("false", "0"),
            "Check A1 profile and plate placement.",
        )
        # The fixed sender leaves timelapse off. This capability notice does not affect the plate.
        require(
            all(
                e.tag.lower() != "error"
                and (
                    e.tag.lower() != "warning"
                    or e.get("msg") == "not_support_traditional_timelapse"
                )
                for e in info.iter()
            ),
            "Resolve slicer warnings before review.",
        )
        settings = xml(z.read(MODEL))
        links = settings.findall('./plate/metadata[@key="gcode_file"]')
        require(
            len(settings.findall("plate")) == 1
            and len(links) == 1
            and links[0].get("value") == GCODE,
            "Incorrect plate link.",
        )
        g = z.read(GCODE)
        require(
            hashlib.md5(g).hexdigest().upper().encode()
            == z.read(GCODE + ".md5").strip().upper(),
            "Embedded G-code checksum failed.",
        )
        require(
            b";===== machine: A1" in g and b"\x00" not in g,
            "No A1 startup or invalid G-code.",
        )

        def field(label):
            hits = re.findall(
                rb"^; " + re.escape(label) + rb" = ([^\r\n]+)\r?$", g, re.M
            )
            require(len(hits) == 1, "Missing or ambiguous G-code settings.")
            return hits[0].decode("ascii").strip()

        require(
            field(b"printer_model") == "Bambu Lab A1"
            and field(b"nozzle_diameter") == "0.6"
            and field(b"curr_bed_type") == "Textured PEI Plate",
            "G-code and plate settings differ.",
        )
        nl = len(re.findall(rb"^; CHANGE_LAYER\r?$", g, re.M))
        require(
            1 <= nl <= 10000
            and re.findall(rb"^; total layer number: (\d+)\r?$", g, re.M)
            == [str(nl).encode()],
            "Layer count mismatch.",
        )
        heights = re.findall(rb"^; Z_HEIGHT: ([0-9.]+)\r?$", g, re.M)
        require(
            len(heights) == nl and 0 < max(float(v) for v in heights) <= 256,
            "Check model height.",
        )
        colors = profile["filament_colour"]
        require(
            isinstance(colors, list)
            and 1 <= len(colors) <= 4
            and field(b"filament_colour").split(";") == colors,
            "Color settings differ.",
        )
        filaments = []
        weight = realnum(meta["weight"], 4000)
        secs = int(meta["prediction"])
        require(0 < secs <= 604800, "Check the time estimate.")
        for x in plate.findall("filament"):
            pos = x.get("id", "")
            rgb = x.get("color", "").upper()
            require(
                pos in ("1", "2", "3", "4")
                and x.get("type") == "PLA"
                and re.fullmatch("#[0-9A-F]{6}", rgb),
                "Expected PLA in AMS slots 1 to 4.",
            )
            # The existing single-color CLI labels slice_info with the chosen spool.
            # Its preset and G-code comment both retain the same factory green.
            default_label = (
                len(colors) == 1 and pos == "1" and colors[0].upper() == "#00AE42"
            )
            require(
                (colors[int(pos) - 1].upper() == rgb or default_label)
                and profile["filament_type"][int(pos) - 1] == "PLA",
                "Filament metadata differs.",
            )
            require(
                all(f["id"] != int(pos) and f["rgb"] != rgb for f in filaments),
                "Duplicate filament ID or ambiguous color.",
            )
            filaments.append(
                dict(
                    id=int(pos),
                    material="PLA",
                    rgb=rgb,
                    grams=float(realnum(x.get("used_g"), 1000)),
                )
            )
        require(
            1 <= len(filaments) <= 4
            and abs(sum(f["grams"] for f in filaments) - float(weight)) < 0.12,
            "Filament totals differ.",
        )
        tools = {int(i) + 1 for i in re.findall(rb"^M620 S(\d+)A\b", g, re.M)}
        require(
            tools == {f["id"] for f in filaments},
            "Filament loads differ from the slice.",
        )
        return dict(
            name=name,
            sha256=hashlib.sha256(data).hexdigest(),
            bytes=len(data),
            profile=SAFE,
            layers=nl,
            grams=float(weight),
            minutes=math.ceil(secs / 60),
            filaments=filaments,
        )


def inspect(data, name):
    try:
        return unpack(data, name)
    except Blocked:
        raise
    except Exception:
        raise Blocked("Invalid or unsupported sliced file.") from None


def live_check(job, report):
    """Accept a full, fresh, direct answer only. Callers must make a new request for each check."""
    require(isinstance(report, dict), "Missing direct printer report.")
    require(
        report.get("gcode_state") in ("IDLE", "FINISH"),
        "Printer is not idle or finished.",
    )
    require(
        type(report.get("print_error")) is int
        and report["print_error"] == 0
        and report.get("hms") == [],
        "Printer errors, alerts or missing diagnostics.",
    )
    require(
        str(report.get("nozzle_diameter")) == "0.6"
        and report.get("nozzle_type") == "hardened_steel",
        "Check the fitted 0.6 mm hardened nozzle.",
    )
    for key in ("nozzle_target_temper", "bed_target_temper"):
        require(
            type(report.get(key)) in (int, float) and report[key] == 0,
            "Heater active or missing report.",
        )
    units = report.get("ams", {}).get("ams", [])
    require(
        isinstance(units, list) and len(units) == 1 and str(units[0].get("id")) == "0",
        "Check AMS configuration.",
    )
    trays = units[0].get("tray", [])
    require(
        len(trays) == 4 and {str(t.get("id")) for t in trays} == set("0123"),
        "Incomplete AMS report.",
    )
    mapping = []
    for f in job["filaments"]:
        matches = [
            int(t["id"]) + 1
            for t in trays
            if t.get("tray_type") == f["material"]
            and str(t.get("tray_color", "")).upper() == f["rgb"][1:] + "FF"
        ]
        require(len(matches) == 1, "No unique exact AMS color and material match.")
        mapping.append([f["id"], matches[0]])
    return mapping
