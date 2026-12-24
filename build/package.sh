#!/bin/sh
# Builds the Windows installer and the Linux packages into dist/.
set -eu
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
export VERSION

cargo build --release --locked
cargo build --release --locked --target x86_64-pc-windows-gnu

mkdir -p dist
makensis -V2 -DVERSION="$VERSION" build/windows/installer.nsi
for format in deb rpm; do
  go run github.com/goreleaser/nfpm/v2/cmd/nfpm@v2.49.2 package -f build/linux/nfpm.yaml -p "$format" -t dist
done
tar -C target/release -czf "dist/converter-$VERSION-linux-x86_64.tar.gz" converter
