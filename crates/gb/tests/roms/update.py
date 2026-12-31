#!/usr/bin/env python3
"""Makes roms.zip, the public test ROMs that tests/roms.rs runs, from the
release of c-sp/game-boy-test-roms that version.txt names.

Only the suites whose licences allow it are kept, with those licences. Run it
after version.txt changed (Renovate proposes new releases; it cannot make the
archive), then the tests, and review what changed in failing.txt:

    python3 crates/gb/tests/roms/update.py
    cargo test -p texel-gb --test roms -- --nocapture
"""

import io
import pathlib
import urllib.request
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
COLLECTION = "c-sp/game-boy-test-roms"
# Blargg's tests and the MBC3 tester are left out: they have no licence.
SUITES = {
    "age-test-roms": "c-sp/age-test-roms",
    "cgb-acid-hell": "mattcurrie/cgb-acid-hell",
    "cgb-acid2": "mattcurrie/cgb-acid2",
    "dmg-acid2": "mattcurrie/dmg-acid2",
    "mealybug-tearoom-tests": "mattcurrie/mealybug-tearoom-tests",
    "mooneye-test-suite": "Gekkio/mooneye-test-suite",
    "rtc3test": "aaaaaa123456789/rtc3test",
    "same-suite": "LIJI32/SameSuite",
}


def get(url: str) -> bytes:
    request = urllib.request.Request(url, headers={"User-Agent": "texel"})
    with urllib.request.urlopen(request, timeout=60) as answer:
        return answer.read()


def main() -> None:
    version = (HERE / "version.txt").read_text().strip()
    release = f"https://github.com/{COLLECTION}/releases/download/{version}/game-boy-test-roms-{version}.zip"
    files = {"VERSION": version.encode()}
    with zipfile.ZipFile(io.BytesIO(get(release))) as collection:
        for name in collection.namelist():
            suite = name.split("/")[0]
            if suite in SUITES and name.endswith((".gb", ".gbc", ".png")):
                files[name] = collection.read(name)
    missing = [s for s in SUITES if not any(n.startswith(f"{s}/") for n in files)]
    if missing:
        raise SystemExit(f"not in {version} any more: {', '.join(missing)}")
    for folder, repository in {"": COLLECTION, **SUITES}.items():
        licence = f"https://raw.githubusercontent.com/{repository}/HEAD/LICENSE"
        files[f"{folder}/LICENSE".lstrip("/")] = get(licence)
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
