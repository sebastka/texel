#!/usr/bin/env bash
# Makes bios.bin from bios.s, with GNU binutils for ARM, for example:
#
#     nix shell nixpkgs#gcc-arm-embedded -c crates/gba/src/bios/build.sh
set -euo pipefail
cd "$(dirname "$0")"
object=$(mktemp)
trap 'rm -f "$object"' EXIT
arm-none-eabi-as -o "$object" bios.s
arm-none-eabi-objcopy -O binary "$object" bios.bin
