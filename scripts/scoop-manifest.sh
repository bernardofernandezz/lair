#!/bin/sh
# Prints the Scoop manifest for a release, from its SHA256SUMS.
#   scripts/scoop-manifest.sh v1.0.0 SHA256SUMS     > bucket/lair.json
#   scripts/scoop-manifest.sh v1.0.0 SHA256SUMS cpu > bucket/lair-cpu.json
set -eu

if [ $# -lt 2 ] || [ $# -gt 3 ]; then
  echo "usage: $0 <tag> <SHA256SUMS> [vulkan|cpu]" >&2
  exit 1
fi

tag=$1
sums=$2
variant=${3:-vulkan}

case "$variant" in
  vulkan | cpu) ;;
  *)
    echo "unknown variant '$variant' (expected vulkan or cpu)" >&2
    exit 1
    ;;
esac

version=${tag#v}
asset="lair-windows-x86_64-${variant}.tar.gz"
base="https://github.com/bernardofernandezz/lair/releases/download/${tag}"
sha=$(awk -v f="$asset" '$2 == f || $2 == "*" f { print tolower($1) }' "$sums")

if [ -z "$sha" ]; then
  echo "error: ${asset} not found in ${sums}" >&2
  exit 1
fi

if [ "$variant" = "vulkan" ]; then
  variant_note="This is the Vulkan GPU build (NVIDIA, AMD, and Intel). On machines without a Vulkan driver, install lair-cpu instead."
else
  variant_note="This is the CPU-only build. For GPU acceleration (NVIDIA, AMD, or Intel), install lair instead."
fi

cat <<JSON
{
    "version": "${version}",
    "description": "Your own AI on your own hardware: local GGUF models, desktop app, agent and APIs",
    "homepage": "https://github.com/bernardofernandezz/lair",
    "license": "MIT",
    "architecture": {
        "64bit": {
            "url": "${base}/${asset}",
            "hash": "${sha}"
        }
    },
    "bin": "lair.exe",
    "shortcuts": [
        ["lair.exe", "lair", "app"]
    ],
    "checkver": "github",
    "autoupdate": {
        "architecture": {
            "64bit": {
                "url": "https://github.com/bernardofernandezz/lair/releases/download/v\$version/lair-windows-x86_64-${variant}.tar.gz"
            }
        },
        "hash": {
            "url": "\$baseurl/SHA256SUMS"
        }
    },
    "notes": [
        "lair requires the Visual C++ Redistributable (https://aka.ms/vs/17/release/vc_redist.x64.exe) if VCRUNTIME140.dll, MSVCP140.dll, or VCOMP140.dll is missing.",
        "${variant_note}"
    ]
}
JSON
