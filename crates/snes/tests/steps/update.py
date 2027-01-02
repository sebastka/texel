#!/usr/bin/env python3
"""Makes steps.zip, what src/steps.rs checks both processors against: the
first few tests of each opcode of SingleStepTests/65816 and
SingleStepTests/spc700, at the commits that version.txt names.

Their licence (MIT) allows it, and is in the archive. Run this after
version.txt changed (Renovate proposes new commits; it cannot make the
archive), with both repositories cloned in a folder:

    python3 crates/snes/tests/steps/update.py FOLDER
    cargo test -p texel-snes steps
"""

import json
import pathlib
import subprocess
import sys
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
EACH = 8


def main() -> None:
    root = pathlib.Path(sys.argv[1])
    files = {"VERSION": (HERE / "version.txt").read_bytes()}
    for line in (HERE / "version.txt").read_text().splitlines():
        name, commit = line.split()
        folder = root / name.rsplit("/", 1)[1]
        here = subprocess.run(["git", "-C", folder, "rev-parse", "HEAD"], check=True, capture_output=True, text=True)
        if here.stdout.strip() != commit:
            raise SystemExit(f"{folder} is not at {commit}")
        licence = next(f for f in folder.iterdir() if f.name.startswith("LICEN"))
        files[f"{folder.name}/LICENSE"] = licence.read_bytes()
        for file in sorted((folder / "v1").glob("*.json")):
            tests = json.loads(file.read_text())[:EACH]
            files[f"{folder.name}/{file.name}"] = json.dumps(tests, separators=(",", ":")).encode()
    with zipfile.ZipFile(HERE / "steps.zip", "w", zipfile.ZIP_DEFLATED, compresslevel=9) as out:
        for name in sorted(files):
            # The same files make the same archive, whenever it is made.
            entry = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            entry.compress_type = zipfile.ZIP_DEFLATED
            entry.external_attr = 0o644 << 16
            out.writestr(entry, files[name])
    print(f"{len(files)} files")


if __name__ == "__main__":
    main()
