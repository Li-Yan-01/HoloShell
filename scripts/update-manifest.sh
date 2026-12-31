#!/bin/sh
# Writes the list the app reads to find out whether there is a newer version:
# for each system, where its update package is and the signature it must carry.
#
#   scripts/update-manifest.sh v0.1.4 <packages> <signatures> > latest.json
#
# <packages> holds the files of the release under the names they are published
# with, <signatures> the `.sig` file of each. The Mac packages are the app in a
# tarball; on Windows the installers are the update packages.
set -eu

tag=$1
packages=$2
signatures=$3
version=${tag#v}
base="https://github.com/Li-Yan-01/HoloShell/releases/download/$tag"

# One entry: the name of a system, then the file for it.
entry() {
  [ -f "$packages/$2" ] || { echo "missing package $2" >&2; exit 1; }
  [ -s "$signatures/$2.sig" ] || { echo "missing signature of $2" >&2; exit 1; }
  jq -n --arg system "$1" --arg url "$base/$2" --rawfile signature "$signatures/$2.sig" \
    '{($system): {url: $url, signature: ($signature | rtrimstr("\n"))}}'
}

{
  entry darwin-aarch64 "HoloShell_${version}_aarch64.app.tar.gz"
  entry darwin-x86_64 "HoloShell_${version}_x64.app.tar.gz"
  # An app installed from the MSI is updated with the MSI, any other with the
  # setup program: the app looks for its own kind first.
  entry windows-x86_64 "HoloShell_${version}_x64-setup.exe"
  entry windows-x86_64-nsis "HoloShell_${version}_x64-setup.exe"
  entry windows-x86_64-msi "HoloShell_${version}_x64_en-US.msi"
  entry windows-aarch64 "HoloShell_${version}_arm64-setup.exe"
} | jq -s --arg version "$version" --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  '{version: $version, pub_date: $date, platforms: add}'
