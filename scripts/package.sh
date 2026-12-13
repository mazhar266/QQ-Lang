#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Stage a self-contained QQL bundle: CLI + libraries + header + the data the
# resolvers actually read. Run after `cargo build --release --features
# vector,fulltext`. Used by .github/workflows/release.yml and testable locally:
#
#     scripts/package.sh qql-v3.0.0-x86_64-linux
#
# The bundle works in place: `cd <name> && ./qql 'Q:1:1'` — the binary's
# default data directory is ./sources.

set -euo pipefail

name="${1:?usage: package.sh <bundle-name>}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

out="dist/$name"
rm -rf "$out"
mkdir -p "$out/lib" "$out/include"

# --- binaries and libraries (copy whichever this platform produced) ---------
release=target/release
for bin in qql qql-index qql-data qql.exe qql-index.exe qql-data.exe; do
    [ -f "$release/$bin" ] && cp "$release/$bin" "$out/"
done
for lib in libqql.so libqql.dylib libqql.a qql.dll qql.dll.lib qql.lib; do
    [ -f "$release/$lib" ] && cp "$release/$lib" "$out/lib/"
done
cp include/qql.h "$out/include/"

# --- data: exactly what the resolvers read, nothing else --------------------
mkdir -p "$out/sources/quran"

cp -r sources/quran/chapters "$out/sources/quran/"
cp sources/quran/TANZIL-LICENSE.txt "$out/sources/quran/"
cp -r sources/hadith "$out/sources/"
cp -r sources/hisnul-muslim "$out/sources/"
cp -r sources/psalms "$out/sources/"
cp -r sources/bible sources/torah "$out/sources/"
# Canonical citation-number maps: what B::6403 resolves through.
cp -r sources/numbering sources/canonical "$out/sources/"
cp -r sources/vectors "$out/sources/"
cp -r sources/fulltext "$out/sources/"
# Tantivy lock files are runtime artifacts, recreated on demand.
rm -f "$out"/sources/fulltext/*/.tantivy-*.lock

cp LICENSE.md README.md "$out/"

# --- smoke test: the staged bundle must answer with its own data ------------
(
    cd "$out"
    bin=./qql; [ -f qql.exe ] && bin=./qql.exe
    "$bin" --compact 'Q:1:1'           | grep -q '"ok":true'
    "$bin" --compact 'b::6403'         | grep -q '"chapter":80'
    "$bin" --compact --numbering=sunnah 'm::162a' | grep -q '"number":"162a"'
    "$bin" --compact 'b::100'          | grep -q '"numbering":"book"'
    "$bin" --compact 'q:1:?"mercy"~1'  | grep -q '"ranked":true'
    "$bin" --compact 'q:1:*"worship"'  | grep -q '"ranked":true'
    "$bin" --compact 'hm:1:1'          | grep -q '"ok":true'
    "$bin" --compact 'ps::1'           | grep -q '"psalm":1,'
    "$bin" --compact 'nt:jhn:3:16'     | grep -q '"book":"JHN"'
    "$bin" --compact 'nt:jhn:1:1'      | grep -q '"grc":'
    "$bin" --compact 'to:gen:32:1'     | grep -q '"bible_ref":"OT:GEN:31:55"'
    "$bin" --compact 'ot:?"covenant"~1' | grep -q '"ranked":true'
)
echo "bundle ok: $out ($(du -sh "$out" | cut -f1))"


# Keep the existing distribution, and offer the same CLI without a corpus.
if [ -f "$out/qql-data" ] || [ -f "$out/qql-data.exe" ]; then
    thin="dist/$name-thin"
    mkdir -p "$thin"
    for bin in qql qql-data qql.exe qql-data.exe; do
        if [ -f "$out/$bin" ]; then cp "$out/$bin" "$thin/"; fi
    done
    cp LICENSE.md README.md "$thin/"
    (
        cd "$thin"
        bin=./qql; [ -f qql.exe ] && bin=./qql.exe
        "$bin" --parse 'Q:2:255' >/dev/null
        "$bin" data --help >/dev/null
    )
fi
