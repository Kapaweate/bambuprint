"""Assemble two to four aligned meshes, map filaments and center on the A1 bed."""

import json
import os
import re
import sys
import zipfile

from slice import BED, OUT, check_a1, presets, run

outname, fil = sys.argv[1:3]
stls = [a for a in sys.argv[3:] if a.endswith(".stl")]
over = {}
FL = 300
N = len(stls)
if N != len(fil.split("|")) or not 2 <= N <= 4:
    raise ValueError()
settings, f = presets(fil, over)
colours = ["#" + x.split("#")[1] for x in fil.split("|")]
proj = outname.replace(".3mf", "_input.3mf")
run(
    [
        "--load-settings",
        settings,
        "--load-filaments",
        f,
        "--curr-bed-type",
        BED,
        "--load-filament-ids",
        ",".join(str(i + 1) for i in range(N)),
        "--assemble",
        "--arrange",
        "0",
        "--orient",
        "0",
        "--outputdir",
        OUT,
        "--export-3mf",
        proj,
    ]
    + stls
)
src = os.path.join(OUT, proj)
fixed = src + ".fixed"
zi = zipfile.ZipFile(src)
zo = zipfile.ZipFile(fixed, "w", zipfile.ZIP_DEFLATED)
for n in zi.namelist():
    d = zi.read(n)
    if n == "Metadata/project_settings.config":
        c = json.loads(d)
        c.update(
            filament_map=["1"] * N,
            filament_map_2=["1"] * N,
            filament_map_mode="Manual",
            filament_colour=colours,
            flush_volumes_matrix=[
                ("0" if i == j else str(FL) if i < j else str(FL * 5 // 6))
                for i in range(N)
                for j in range(N)
            ],
        )
        d = json.dumps(c, indent=4).encode()
    elif n == "Metadata/model_settings.config":
        t = d.decode()
        t = re.sub(
            r'<metadata key="filament_map_mode" value="[^"]*"/>',
            '<metadata key="filament_map_mode" value="Manual"/>\n    <metadata key="filament_maps" value="%s"/>'
            % " ".join("1" * N),
            t,
        )
        d = t.encode()
    elif n == "3D/3dmodel.model":
        t = d.decode()
        t = re.sub(
            r'(<item [^>]*transform=")[^"]*"', r'\g<1>1 0 0 0 1 0 0 0 1 128 128 0"', t
        )
        d = t.encode()
    zo.writestr(n, d)
zo.close()
os.replace(fixed, src)
run(
    [
        "--curr-bed-type",
        BED,
        "--slice",
        "0",
        "--outputdir",
        OUT,
        "--export-3mf",
        outname,
        src,
    ]
)
check_a1(os.path.join(OUT, outname))
