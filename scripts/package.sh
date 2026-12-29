#!/bin/sh
# Packs the downloads that the website offers, into website/public/downloads.
#
# Delta for Linux is built in a container with an old system, because a program only runs with the
# glibc it was built with or a newer one: this one is from 2020. It needs Docker.
# Delta for Windows cannot be built here. Put a delta.exe that was built with `make` on Windows into
# dist, and it is packed too.
set -eu
cd "$(dirname "$0")/.."

image=rust:1.94-bullseye
work=target/package
downloads=website/public/downloads
mkdir -p "$work/linux" "$downloads"

docker run --rm --user "$(id -u):$(id -g)" \
    --volume "$PWD:/delta:ro" --volume "$PWD/$work/linux:/build" --workdir /delta \
    --env CARGO_HOME=/build/cargo --env CARGO_TARGET_DIR=/build/target \
    "$image" cargo build --release --locked --bin delta

# The folders are those of ~/.local, so that unpacking it there installs it.
stage=$(mktemp -d "$work/stage.XXXXXX")
linux=$stage/linux/delta
install -Dm 755 "$work/linux/target/release/delta" "$linux/bin/delta"
install -Dm 644 assets/delta.svg "$linux/share/icons/hicolor/scalable/apps/delta.svg"
install -Dm 644 assets/delta.desktop "$linux/share/applications/delta.desktop"
install -Dm 644 -t "$linux/share/licenses/delta" LICENSE NOTICE assets/fonts/*-OFL.txt assets/fonts/*-LICENSE.txt
# Only files: with the folders in it, unpacking would change the permissions of those in ~/.local.
(cd "$stage/linux" && find delta -type f | sort) > "$stage/files"
tar --create --gzip --owner=0 --group=0 --numeric-owner --directory "$stage/linux" \
    --files-from "$stage/files" --file "$downloads/delta-linux-x86_64.tar.gz"

if [ -f dist/delta.exe ]; then
    windows=$stage/windows
    install -Dm 644 dist/delta.exe "$windows/delta.exe"
    install -Dm 644 scripts/delta-setup.ps1 "$windows/delta-setup.ps1"
    # One file, so that removing Delta has nothing to search for.
    tail -n +1 LICENSE NOTICE assets/fonts/*-OFL.txt assets/fonts/*-LICENSE.txt > "$windows/delta-licenses.txt"
    (cd "$windows" && zip -qr "$OLDPWD/$stage/windows.zip" .)
    mv "$stage/windows.zip" "$downloads/delta-windows-x86_64.zip"
else
    echo "There is no dist/delta.exe, so the download for Windows stays as it is."
fi

ls -l "$downloads"
echo "Now change the version and the sizes in website/lib/site.ts if they are different."
