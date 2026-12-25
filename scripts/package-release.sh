#!/bin/sh
set -eu
if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
    echo "Usage: sh scripts/package-release.sh <vVERSION> <rust-target> [binary-directory]" >&2
    exit 1
fi
tag=$1
target=$2
case "$tag" in v[0-9]*) ;; *) echo "Expected a v-prefixed version" >&2; exit 1 ;; esac
case "$tag" in *[!a-zA-Z0-9.+-]*) echo "Invalid version" >&2; exit 1 ;; esac
case "$target" in
    aarch64-apple-darwin|x86_64-unknown-linux-musl|aarch64-unknown-linux-musl) ;;
    *) echo "Unsupported release target: $target" >&2; exit 1 ;;
esac
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
binary_directory=${3:-$root/target/$target/release}
for binary in feishu-wol wol; do
    if [ ! -x "$binary_directory/$binary" ]; then
        echo "Missing release binary: $binary_directory/$binary" >&2
        exit 1
    fi
done
mkdir -p "$root/dist"
staging=$(mktemp -d "$root/dist/.package.XXXXXX")
trap 'rm -rf "$staging"' EXIT HUP INT TERM
name="feishu-wol-$tag-$target"
mkdir "$staging/$name"
cp "$binary_directory/feishu-wol" "$binary_directory/wol" "$staging/$name/"
cp "$root/README.md" "$staging/$name/README.md"
cp "$root/scripts/install.sh" "$staging/$name/install.sh"
chmod 755 "$staging/$name/feishu-wol" "$staging/$name/wol" "$staging/$name/install.sh"
tar -czf "$root/dist/$name.tar.gz" -C "$staging" "$name"
printf '%s\n' "$root/dist/$name.tar.gz"
