#!/usr/bin/env python3
"""Makes roms.zip, the public test ROMs that tests/roms.rs runs, from the
release of pinobatch/holy-mapperel that version.txt names.

That one's licence (zlib) allows it, and is in the archive. Most other tests
of this console have none: tests/roms.rs runs those from a folder outside of
the repository. Run this after version.txt changed (Renovate proposes new
releases; it cannot make the archive), then the tests, and review what changed
in failing.txt. It needs the command 7z, for the release's own archive:

    python3 crates/nes/tests/roms/update.py
    cargo test -p texel-nes --test roms -- --nocapture
"""

import pathlib
import subprocess
import tempfile
import urllib.request
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
REPOSITORY = "pinobatch/holy-mapperel"


def get(url: str) -> bytes:
    request = urllib.request.Request(url, headers={"User-Agent": "texel"})
    with urllib.request.urlopen(request, timeout=60) as answer:
        return answer.read()


def main() -> None:
    version = (HERE / "version.txt").read_text().strip()
    release = f"https://github.com/{REPOSITORY}/releases/download/{version}"
    licence = f"https://raw.githubusercontent.com/{REPOSITORY}/{version}/LICENSE"
    files = {"VERSION": version.encode(), "holy-mapperel/LICENSE": get(licence)}
    with tempfile.TemporaryDirectory() as folder:
        archive = pathlib.Path(folder, "release.7z")
        archive.write_bytes(get(f"{release}/holy-mapperel-bin-{version.lstrip('v')}.7z"))
        out = pathlib.Path(folder, "out")
        subprocess.run(["7z", "x", f"-o{out}", archive], check=True, stdout=subprocess.DEVNULL)
        for rom in out.rglob("*.nes"):
            files[f"holy-mapperel/{rom.name}"] = rom.read_bytes()
    if len(files) < 20:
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
