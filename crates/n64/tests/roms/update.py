#!/usr/bin/env python3
"""Makes roms.zip, the public test ROMs that tests/roms.rs runs, from the
commit of PeterLemon/N64 that version.txt names.

They are in the public domain (the Unlicense, in the archive), but for the
start-up code at the beginning of each, which is the console maker's: it is
left out, and tests/roms.rs does what it does. Run this after version.txt
changed (Renovate proposes new commits; it cannot make the archive), then the
tests, and review what changed in results.txt:

    python3 crates/n64/tests/roms/update.py
    cargo test -p texel-n64 --test roms -- --nocapture
"""

import concurrent.futures
import json
import pathlib
import urllib.parse
import urllib.request
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
REPOSITORY = "PeterLemon/N64"
FOLDERS = ("CPUTest/", "RSPTest/", "RDPTest/")
# The header, then the start-up code.
CODE = slice(0x40, 0x1000)


def get(url: str) -> bytes:
    request = urllib.request.Request(url, headers={"User-Agent": "texel"})
    with urllib.request.urlopen(request, timeout=60) as answer:
        return answer.read()


def main() -> None:
    version = (HERE / "version.txt").read_text().strip()
    tree = json.loads(get(f"https://api.github.com/repos/{REPOSITORY}/git/trees/{version}?recursive=1"))
    if tree["truncated"]:
        raise SystemExit("the list of files is cut short")
    names = [e["path"] for e in tree["tree"] if e["path"] == "LICENSE" or (e["path"].startswith(FOLDERS) and e["path"].upper().endswith(".N64"))]

    def rom(name: str) -> tuple[str, bytes]:
        data = bytearray(get(f"https://raw.githubusercontent.com/{REPOSITORY}/{version}/{urllib.parse.quote(name)}"))
        if name != "LICENSE":
            data[CODE] = bytes(CODE.stop - CODE.start)
            # (Padded to what a cartridge holds.)
            data = data.rstrip(b"\0")
        return name, bytes(data)

    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        files = dict(pool.map(rom, names))
    if "LICENSE" not in files or len(files) < 100:
        raise SystemExit(f"not in {version} any more")
    files["VERSION"] = version.encode()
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
