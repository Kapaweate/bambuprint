# Flatten Bambu system presets (they inherit from parents) and slice STLs with the Bambu Studio CLI.
import glob
import json
import os
import subprocess
import sys
import time

SYS = "/opt/bbl"
BIN = "/opt/studio"
OUT = "/job/sliced"
os.mkdir(OUT)


def find(kind, name):
    return glob.glob(
        os.path.join(SYS, kind, "**", glob.escape(name) + ".json"), recursive=True
    )[0]  # presets may sit in brand subfolders


def flat(kind, name):
    d = json.load(open(find(kind, name)))
    if d.get("inherits"):
        base = flat(kind, d["inherits"])
        base.update(d)
        d = base
    # the A1's own start, end, filament-change, layer-change and time-lapse G-code live in "include" template files, not in the
    # inheritance chain; without them the output carries generic start code (no slot loading, no A1 wipe or levelling)
    for inc in d.pop("include", None) or []:
        t = json.load(open(find(kind, inc)))
        d.update(
            {
                k: v
                for k, v in t.items()
                if k not in ("name", "instantiation", "type", "from")
            }
        )
    d.pop("inherits", None)
    return d


def dump(kind, name, over=None, tag=""):
    d = flat(kind, name)
    d.update(over or {})
    d["from"] = "User" if over else d.get("from", "system")
    path = os.path.join(OUT, "_%s%s.json" % (kind, tag))
    json.dump(d, open(path, "w"), indent=1)
    return path


def presets(fil, over):
    """Write the flattened machine, process and filament presets; return (settings arg, filaments arg)."""
    fils = [
        x.split("#") + [""] for x in fil.split("|")
    ]  # several filaments: "name#RRGGBB|name#RRGGBB"
    nz = "0.6"
    m = dump("machine", "Bambu Lab A1 %s nozzle" % nz)
    pr = dump("process", "0.24mm Optimal @BBL A1 %s nozzle" % nz, over)
    f = ";".join(
        dump(
            "filament",
            x[0],
            {"default_filament_colour": ["#" + x[1]]} if x[1] else None,
            str(i),
        )
        for i, x in enumerate(fils)
    )
    return m + ";" + pr, f


def run(args):
    """Run the slicer; fail unless it wrote a fresh result file (a stale one must not pass as success)."""
    t = time.time()
    r = subprocess.run(
        [BIN, "--debug", "1"] + args, capture_output=True, text=True, timeout=1800
    )
    rj = os.path.join(OUT, "result.json")
    if not os.path.exists(rj) or os.path.getmtime(rj) < t:
        sys.exit(1)
    res = json.load(open(rj))
    if r.returncode or res.get("return_code") != 0:
        sys.exit(1)


BED = "Textured PEI Plate"


def check_a1(path):
    """Refuse a sliced file that lacks the A1's start code or the textured-plate bed temperature."""
    import zipfile

    g = zipfile.ZipFile(path).read("Metadata/plate_1.gcode").decode()
    bad = [
        w
        for w, ok in (
            ("no A1 start code", ";===== machine: A1" in g),
            ("bed type is not " + BED, "; curr_bed_type = " + BED in g),
            ("generic prime line present", "G1 X10.1 Y200" not in g),
        )
        if not ok
    ]
    if bad:
        os.remove(path)
        print("REFUSED %s: %s" % (path, "; ".join(bad)))
        sys.exit(1)


def label_colour(path, colour):
    """Single-colour files come out labelled with the slicer's default green. Write the real colour into the file's summary
    (what the printer screen shows); the G-code and its checksum are left untouched."""
    import re
    import zipfile

    zi = zipfile.ZipFile(path)
    tmp = path + ".tmp"
    zo = zipfile.ZipFile(tmp, "w", zipfile.ZIP_DEFLATED)
    for n in zi.namelist():
        d = zi.read(n)
        if n == "Metadata/slice_info.config":
            d = re.sub(
                rb'(<filament id="1"[^>]*color=")[^"]*"',
                lambda m: m.group(1) + colour.encode() + b'"',
                d,
            )
        if n == "Metadata/slice_info.config":
            d = d.replace(
                b'key="printer_model_id" value=""',
                b'key="printer_model_id" value="N2S"',
            )  # the A1's model code (model_id in the system file "Bambu Lab A1.json"); the command line leaves it empty
        zo.writestr(n, d)
    zo.close()
    os.replace(tmp, path)


if __name__ == "__main__":
    fil, outname, stl = sys.argv[1], sys.argv[2], sys.argv[3]
    over = {}
    settings, f = presets(fil, over)
    run(
        [
            "--load-settings",
            settings,
            "--load-filaments",
            f,
            "--curr-bed-type",
            BED,
            "--slice",
            "0",
            "--outputdir",
            OUT,
            "--export-3mf",
            outname,
        ]
        + [stl]
    )
    check_a1(os.path.join(OUT, outname))
    if "#" in fil and "|" not in fil:
        label_colour(os.path.join(OUT, outname), "#" + fil.split("#")[1])
