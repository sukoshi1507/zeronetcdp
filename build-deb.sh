#!/bin/sh
# Builds zeronetcdp_<version>_arm64.deb in this folder. Needs rustup's
# aarch64-unknown-linux-musl target and dpkg-deb.
set -eu
cd "$(dirname "$0")"
cargo build --release --locked --target aarch64-unknown-linux-musl
bin=${CARGO_TARGET_DIR:-target}/aarch64-unknown-linux-musl/release
pkg=$(sed -n 's/^Package: //p' packaging/control)
ver=$(sed -n 's/^Version: //p' packaging/control)
arch=$(sed -n 's/^Architecture: //p' packaging/control)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
chmod 0755 "$root"

install -d "$root/DEBIAN"
install -m 0644 packaging/control "$root/DEBIAN/control"
install -m 0755 packaging/postinst packaging/prerm "$root/DEBIAN/"
install -Dm755 "$bin/zeronetcdp" "$root/usr/share/APPLaunch/bin/zeronetcdp"
install -Dm755 "$bin/zeronetcdp-helper" "$root/usr/lib/zeronetcdp/zeronetcdp-helper"
install -Dm644 packaging/zeronetcdp.desktop "$root/usr/share/APPLaunch/applications/zeronetcdp.desktop"
install -Dm644 packaging/zeronetcdp.png "$root/usr/share/APPLaunch/share/images/zeronetcdp.png"
install -Dm644 packaging/zeronetcdp-helper.socket "$root/usr/lib/systemd/system/zeronetcdp-helper.socket"
install -Dm644 packaging/zeronetcdp-helper.service "$root/usr/lib/systemd/system/zeronetcdp-helper.service"
install -Dm644 packaging/gh0st-app-NOTICES.txt "$root/usr/share/doc/zeronetcdp/gh0st-app-NOTICES.txt"
install -Dm644 packaging/zerostack-cardputer3d-LICENSE.txt "$root/usr/share/doc/zeronetcdp/zerostack-cardputer3d-LICENSE.txt"

dpkg-deb --root-owner-group --build "$root" "${pkg}_${ver}_${arch}.deb"
