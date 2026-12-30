#!/usr/bin/env bash
# Usage: ./build.sh linux|windows — puts a ready-to-send archive into dist/.
# Needs Rust with the x86_64-pc-windows-msvc target, cargo-zigbuild, cargo-xwin, ziglang,
# LLVM (clang, lld, llvm-rc), fontconfig headers, unzip and bsdtar. .github/workflows/release.yml installs them all.
set -euo pipefail
cd "$(dirname "$0")"
ET=2.7.2
UPX=4.2.4
TOOLS=${CONNECTICUS_TOOLCHAIN:-$HOME/.local/share/connecticus-toolchain}
mkdir -p "$TOOLS"
# A private toolchain if there is one; otherwise, as on GitHub, the tools from PATH.
if [ -d "$TOOLS/rustup" ]; then
    export RUSTUP_HOME=$TOOLS/rustup CARGO_HOME=$TOOLS/cargo PATH=$TOOLS/zig/bin:$TOOLS/cargo/bin:$TOOLS/xwin/bin:$PATH
fi
export XWIN_CACHE_DIR=$TOOLS/xwin-cache CARGO_TARGET_DIR=$TOOLS/target-$1

case $1 in
linux) sum=5778924eea15fc83f5019cbc26f578bb7d20e9e597c9306244d3561304b1329f ;;
windows) sum=db80fa6721df18cd2a11df9a9ee5061fc39d6ce2ffca005f213eb2b5d9c8bc95 ;;
*) echo "linux или windows" >&2; exit 1 ;;
esac

name=easytier-$1-x86_64
zip=$TOOLS/$name-v$ET.zip
[ -f "$zip" ] || curl -fL -o "$zip" "https://github.com/EasyTier/EasyTier/releases/download/v$ET/$name-v$ET.zip"
echo "$sum  $zip" | sha256sum -c --quiet

if [ "$1" = linux ]; then
    upx=$TOOLS/upx-$UPX.tar.xz
    [ -f "$upx" ] || curl -fL -o "$upx" "https://github.com/upx/upx/releases/download/v$UPX/upx-$UPX-amd64_linux.tar.xz"
    echo "75cab4e57ab72fb4585ee45ff36388d280c7afd72aa03e8d4b9c3cbddb474193  $upx" | sha256sum -c --quiet
    # zig links against an old glibc, so the binary also runs on older distributions.
    cargo zigbuild --release --locked --target x86_64-unknown-linux-gnu.2.31
else
    cargo xwin build --release --locked --target x86_64-pc-windows-msvc
fi

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
out=$stage/Connecticus
mkdir -p "$out" dist
cp -r packaging/licenses "$out/"
if [ "$1" = linux ]; then
    unzip -qj "$zip" "$name/easytier-core" "$name/easytier-cli" -d "$out"
    # EasyTier packs its Linux files. Unpacking them on every start costs more than all the
    # work easytier-cli does, and the app starts it every few seconds.
    tar -C "$stage" -xf "$upx"
    "$stage/upx-$UPX-amd64_linux/upx" -qq -d "$out/easytier-core" "$out/easytier-cli"
    cp "$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release/connecticus" packaging/connecticus.desktop packaging/connecticus-mime.xml "$out/"
    cp assets/logo.svg "$out/connecticus.svg"
    cp assets/logo-256.png "$out/connecticus.png"
    cp packaging/install.sh packaging/uninstall.sh "$out/"
    chmod 755 "$out"/{connecticus,easytier-core,easytier-cli,install.sh,uninstall.sh}
    tar -C "$stage" -czf dist/connecticus-linux-x86_64.tar.gz Connecticus
else
    unzip -qj "$zip" "$name/easytier-core.exe" "$name/easytier-cli.exe" "$name/*.dll" "$name/*.sys" -d "$out"
    cp "$CARGO_TARGET_DIR/x86_64-pc-windows-msvc/release/connecticus.exe" "$out/Connecticus.exe"
    rm -f dist/connecticus-windows-x86_64.zip
    (cd "$stage" && bsdtar -a -cf "$OLDPWD/dist/connecticus-windows-x86_64.zip" Connecticus)
fi
ls -lh dist
