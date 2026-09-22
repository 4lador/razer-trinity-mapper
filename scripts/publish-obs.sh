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
# Usage:
#   scripts/publish-obs.sh              # build + upload
#   scripts/publish-obs.sh --dry-run    # build only, artifacts in target/obs
set -euo pipefail

OBS_API="https://api.opensuse.org"
OBS_PROJECT="home:4lador:razer-trinity-mapper"
OBS_PACKAGE="razer-trinity-mapper"
DIST="target/obs"

DRY_RUN=0
for arg in "$@"; do
    case "$arg" in
        --dry-run) DRY_RUN=1 ;;
        *)         echo "unknown option: $arg"; exit 1 ;;
    esac
done

cd "$(git rev-parse --show-toplevel)"

VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
SPEC_VERSION="$(sed -n 's/^Version:[[:space:]]*//p' packaging/obs/razer-trinity-mapper.spec)"
if [ -z "$VERSION" ] || [ "$VERSION" != "$SPEC_VERSION" ]; then
    echo "error: workspace version ($VERSION) and spec Version ($SPEC_VERSION) differ"
    echo "hint: bump both Cargo.toml and packaging/obs/razer-trinity-mapper.spec"
    exit 1
fi

SRC="razer-trinity-mapper-$VERSION.tar.gz"

echo "==> building $SRC (git archive HEAD)"
rm -rf "$DIST"
mkdir -p "$DIST"
git archive --format=tar.gz --prefix="razer-trinity-mapper-$VERSION/" -o "$DIST/$SRC" HEAD

echo "==> vendoring dependencies (cargo vendor --locked)"
(
    cd "$DIST"
    tar -xzf "$SRC"
    cd "razer-trinity-mapper-$VERSION"
    cargo vendor --locked vendor > ../cargo-config
    mkdir -p .cargo
    mv ../cargo-config .cargo/config
)
tar --zstd -cf "$DIST/vendor.tar.zst" -C "$DIST/razer-trinity-mapper-$VERSION" vendor .cargo
rm -rf "$DIST/razer-trinity-mapper-$VERSION"

if [ "$DRY_RUN" = 1 ]; then
    echo "Dry run: uploads skipped, artifacts kept in $DIST"
    ls -la "$DIST"
    exit 0
fi

echo "==> uploading to $OBS_PROJECT/$OBS_PACKAGE"
for f in "packaging/obs/razer-trinity-mapper.spec" "$DIST/$SRC" "$DIST/vendor.tar.zst"; do
    name="$(basename "$f")"
    echo "    PUT $name"
    curl --netrc -fsSL -X PUT --data-binary "@$f" \
        "$OBS_API/source/$OBS_PROJECT/$OBS_PACKAGE/$name?comment=v$VERSION" >/dev/null
done

echo "Done."
echo "Builds: https://build.opensuse.org/package/show/$OBS_PROJECT/$OBS_PACKAGE"
