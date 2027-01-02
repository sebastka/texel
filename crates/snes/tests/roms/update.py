#!/usr/bin/env python3
"""Makes roms.zip, the public test ROMs that tests/roms.rs runs, from the
release of gilyon/snes-tests that version.txt names.

That one's licence (MIT) allows it, and is in the archive. The other large
collection has none: tests/roms.rs runs it from a folder outside of the
repository. Run this after version.txt changed (Renovate proposes new
releases; it cannot make the archive), then the tests, and review what changed
in failing.txt:

    python3 crates/snes/tests/roms/update.py
    cargo test -p texel-snes --test roms -- --nocapture
"""

import io
import pathlib
import urllib.request
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
REPOSITORY = "gilyon/snes-tests"


def main() -> None:
    version = (HERE / "version.txt").read_text().strip()
    url = f"https://github.com/{REPOSITORY}/releases/download/{version}/snes-tests.zip"
    request = urllib.request.Request(url, headers={"User-Agent": "texel"})
    with urllib.request.urlopen(request, timeout=60) as answer:
        archive = zipfile.ZipFile(io.BytesIO(answer.read()))
    files = {"VERSION": version.encode()}
    for name in archive.namelist():
        short = name.rsplit("/", 1)[-1]
        if short == "LICENSE" or short.endswith(".sfc"):
            files[f"gilyon/{short}"] = archive.read(name)
    if "gilyon/LICENSE" not in files or len(files) < 5:
        raise SystemExit(f"not in {version} any more")
    with zipfile.ZipFile(HERE / "roms.zip", "w", zipfile.ZIP_DEFLATED, compresslevel=9) as out:
        for name in sorted(files):
            # The same files make the same archive, whenever it is made.
            entry = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            entry.compress_type = zipfile.ZIP_DEFLATED
            entry.external_attr = 0o644 << 16
            out.writestr(entry, files[name])
    print(f"{version}: {len(files)} files")


if __name__ == "__main__":
    main()
