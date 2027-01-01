#!/usr/bin/env python3
"""Makes roms.zip, the public test ROMs that tests/roms.rs runs, from the
commits that versions.txt names (and one file without versions, by its hash).

All have licences that allow it, which are kept with them. Run it after
versions.txt changed (Renovate proposes new commits; it cannot make the
archive), then the tests, and review what changed in failing.txt:

    python3 crates/gba/tests/roms/update.py
    cargo test -p texel-gba --test roms -- --nocapture
"""

import hashlib
import io
import pathlib
import tarfile
import urllib.request
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
SOURCES = {
    "jsmolka": "https://codeload.github.com/jsmolka/gba-tests/tar.gz/{}",
    "alyosha": "https://codeload.github.com/alyosha-tas/gba-tests/tar.gz/{}",
    "destoer": "https://codeload.github.com/destoer/gba_tests/tar.gz/{}",
    "nba": "https://codeberg.org/nba-emu/hw-test/archive/{}.tar.gz",
}
# Built by its author from each change; only the last is there.
SUITE = "https://s3.amazonaws.com/mgba/suite-latest.zip"
SUITE_LICENCE = "https://raw.githubusercontent.com/mgba-emu/suite/HEAD/LICENSE"


def get(url: str) -> bytes:
    request = urllib.request.Request(url, headers={"User-Agent": "texel"})
    with urllib.request.urlopen(request, timeout=60) as answer:
        return answer.read()


def main() -> None:
    text = (HERE / "versions.txt").read_text()
    versions = dict(line.split() for line in text.splitlines() if line and not line.startswith("#"))
    files = {"VERSIONS": text.encode()}
    for name, address in SOURCES.items():
        with tarfile.open(fileobj=io.BytesIO(get(address.format(versions[name])))) as archive:
            for member in archive.getmembers():
                path = member.name.split("/", 1)[-1]
                # (The author's own archive is of tests replaced by others.)
                if not member.isfile() or path.startswith("archive/"):
                    continue
                if path.endswith(".gba") or path == "LICENSE":
                    files[f"{name}/{path}"] = archive.extractfile(member).read()
    with zipfile.ZipFile(io.BytesIO(get(SUITE))) as archive:
        suite = archive.read("suite.gba")
    found = hashlib.sha256(suite).hexdigest()
    if found != versions["mgba"]:
        raise SystemExit(f"the suite is now {found}: put it in versions.txt if it should be")
    files["mgba/suite.gba"] = suite
    files["mgba/LICENSE"] = get(SUITE_LICENCE)
    for name in versions:
        if f"{name}/LICENSE" not in files:
            raise SystemExit(f"no licence for {name}")
    with zipfile.ZipFile(HERE / "roms.zip", "w", zipfile.ZIP_DEFLATED, compresslevel=9) as out:
        for name in sorted(files):
            # The same files make the same archive, whenever it is made.
            entry = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            entry.compress_type = zipfile.ZIP_DEFLATED
            entry.external_attr = 0o644 << 16
            out.writestr(entry, files[name])
    print(f"{len(files)} files")


if __name__ == "__main__":
    main()
