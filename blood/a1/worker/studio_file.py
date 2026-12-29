"""Prepare a print-only .gcode.3mf for Studio from one locally sliced A1 plate. Offline."""

import argparse
import hashlib
import json
import re
import xml.etree.ElementTree as ET
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

GCODE = "Metadata/plate_1.gcode"
INFO = "Metadata/slice_info.config"
MODEL = "3D/3dmodel.model"
SETTINGS = "Metadata/model_settings.config"


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def prepare(src, dest):
    require(dest.name.endswith(".gcode.3mf"), "use an output name ending in .gcode.3mf")
    with ZipFile(src) as z:
        names = z.namelist()
        require(len(names) == len(set(names)), "duplicate entries")
        require(
            [n for n in names if n.endswith(".gcode")] == [GCODE],
            "need one sliced plate",
        )
        g = z.read(GCODE)
        require(
            hashlib.md5(g).hexdigest().upper().encode()
            == z.read(GCODE + ".md5").strip().upper(),
            "G-code checksum mismatch",
        )
        config = json.loads(z.read("Metadata/project_settings.config"))
        require(
            config["printer_model"] == "Bambu Lab A1"
            and config["nozzle_diameter"] == ["0.6"]
            and config["curr_bed_type"] == "Textured PEI Plate",
            "expected A1 0.6 mm textured PEI",
        )
        for line in [
            b"; printer_model = Bambu Lab A1",
            b"; nozzle_diameter = 0.6",
            b"; curr_bed_type = Textured PEI Plate",
        ]:
            require(line in g.splitlines(), "G-code settings mismatch")
        require(b";===== machine: A1" in g, "missing A1 start sequence")
        info = ET.fromstring(z.read(INFO))
        plates = info.findall("plate")
        require(len(plates) == 1, "need one plate summary")
        data = {m.get("key"): m.get("value") for m in plates[0].findall("metadata")}
        require(
            data["printer_model_id"] in ("", "N2S")
            and data["nozzle_diameters"] == "0.6",
            "wrong model or nozzle",
        )
        require(data.get("outside", "false") in ("false", "0"), "outside bed")
        slots = [
            (f.get("id"), f.get("type"), f.get("color"))
            for f in plates[0].findall("filament")
        ]
        require(0 < len(slots) <= 4, "check AMS mapping")
        settings = ET.fromstring(z.read(SETTINGS))
        require(
            len(settings.findall("plate")) == 1
            and settings.find('./plate/metadata[@key="gcode_file"]').get("value")
            == GCODE,
            "wrong G-code link",
        )
        for elem in list(settings):
            if elem.tag in ("object", "assemble"):
                settings.remove(elem)
        plate = settings.find("plate")
        for elem in plate.findall("model_instance"):
            plate.remove(elem)
        # Match Studio's SkipModel export. Keep original namespaces and package metadata.
        model, count = re.subn(
            rb"<resources\b.*?</build>",
            b"<resources/>\n <build/>",
            z.read(MODEL),
            flags=re.S,
        )
        require(
            count == 1 and not ET.fromstring(model).findall(".//{*}object"),
            "unexpected model format",
        )
        summary = z.read(INFO).replace(
            b'key="printer_model_id" value=""', b'key="printer_model_id" value="N2S"'
        )
        require(
            b'key="printer_model_id" value="N2S"' in summary,
            "unknown A1 summary format",
        )
        edits = {
            MODEL: model,
            SETTINGS: ET.tostring(settings, encoding="utf-8", xml_declaration=True),
            INFO: summary,
        }
        # Never overwrite an existing job. Only emit a validated archive.
        import io

        buf = io.BytesIO()
        with ZipFile(buf, "w", ZIP_DEFLATED) as out:
            for n in names:
                if not n.startswith("3D/") or n == MODEL:
                    out.writestr(n, edits[n] if n in edits else z.read(n))
        with ZipFile(buf) as check:
            require(
                check.testzip() is None and check.read(GCODE) == g,
                "output verification failed",
            )
        with dest.open("xb") as out:
            out.write(buf.getvalue())
    print(dest, "•", data["weight"], "g •", slots)
    print(
        "G-code unchanged. Offline copy only. Review placement, current status, bed camera and AMS before sending."
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("slice", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        prepare(args.slice, args.output)
    except (ValueError, OSError, KeyError, ET.ParseError, AttributeError) as exc:
        parser.error(str(exc))
