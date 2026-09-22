#!/usr/bin/env bash
# Build and upload the package sources to the Open Build Service.
#
# Follows the openSUSE Rust packaging convention: the pristine source
# tarball and the vendored dependencies are uploaded as two separate
# files (spec Source0 + Source1).
#
# Prerequisites:
#   - ~/.netrc entry (mode 600):
#       machine api.opensuse.org login <user> password <pass>
#   - cargo, curl and tar with zstd support on PATH
#
# Usage: just publish-obs   (from the repository root)
set -euo pipefail

OBS_API="https://api.opensuse.org"
OBS_PROJECT="home:4lador:razer-trinity-mapper"
OBS_PACKAGE="razer-trinity-mapper"

cd "$(git rev-parse --show-toplevel)"

VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
SPEC_VERSION="$(sed -n 's/^Version:[[:space:]]*//p' packaging/obs/razer-trinity-mapper.spec)"
if [ -z "$VERSION" ] || [ "$VERSION" != "$SPEC_VERSION" ]; then
    echo "error: workspace version ($VERSION) and spec Version ($SPEC_VERSION) differ"
    echo "hint: bump both Cargo.toml and packaging/obs/razer-trinity-mapper.spec"
    exit 1
fi

SRC="razer-trinity-mapper-$VERSION.tar.gz"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "==> building $SRC (git archive HEAD)"
git archive --format=tar.gz --prefix="razer-trinity-mapper-$VERSION/" -o "$TMP/$SRC" HEAD

echo "==> vendoring dependencies (cargo vendor)"
(
    cd "$TMP"
    tar -xzf "$SRC"
    cd "razer-trinity-mapper-$VERSION"
    cargo vendor --locked vendor > ../cargo-config
    mkdir -p .cargo
    mv ../cargo-config .cargo/config
    cd ..
    tar --zstd -cf "$TMP/vendor.tar.zst" -C "razer-trinity-mapper-$VERSION" vendor .cargo
)

echo "==> uploading to $OBS_PROJECT/$OBS_PACKAGE"
for f in "packaging/obs/razer-trinity-mapper.spec" "$TMP/$SRC" "$TMP/vendor.tar.zst"; do
    name="$(basename "$f")"
    echo "    PUT $name"
    curl --netrc -fsSL -X PUT --data-binary "@$f" \
        "$OBS_API/source/$OBS_PROJECT/$OBS_PACKAGE/$name?comment=v$VERSION" >/dev/null
done

echo "Done."
echo "Builds: https://build.opensuse.org/package/show/$OBS_PROJECT/$OBS_PACKAGE"
