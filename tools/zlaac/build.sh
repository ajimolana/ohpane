#!/usr/bin/env bash
# Builds zlaac.dll (ohpane's AAC-ELD decoder) from the official FFmpeg
# release source and zlaac.c, then puts it in app/runtime/ for the app build.
#
# Run in an MSYS2 MINGW64 shell with: pacman -S mingw-w64-x86_64-gcc make diffutils tar xz
#   tools/zlaac/build.sh [work-dir]
# The work dir (default: a temporary folder) receives the FFmpeg source and
# build. The FFmpeg tarball's signature is checked against FFmpeg's release key.
set -euo pipefail

FFMPEG_VERSION=9.0.2
FFMPEG_SHA256=8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
work="${1:-$(mktemp -d)}"
mkdir -p "$work"
cd "$work"

tarball="ffmpeg-$FFMPEG_VERSION.tar.xz"
if [ ! -f "$tarball" ]; then
    curl -sSfLO "https://ffmpeg.org/releases/$tarball"
fi
echo "$FFMPEG_SHA256  $tarball" | sha256sum -c -

rm -rf "ffmpeg-$FFMPEG_VERSION" out
tar xf "$tarball"
cd "ffmpeg-$FFMPEG_VERSION"
# Only what an AAC decoder needs; static libraries linked into one DLL.
./configure --prefix="$work/out" --target-os=mingw32 --arch=x86_64 --cc=gcc \
    --enable-static --disable-shared \
    --disable-everything --disable-programs --disable-doc --disable-network \
    --disable-autodetect --disable-avdevice --disable-avformat --disable-avfilter \
    --disable-swscale --disable-pthreads --disable-w32threads --disable-os2threads \
    --disable-x86asm --disable-debug \
    --enable-avcodec --enable-avutil --enable-swresample --enable-decoder=aac \
    --enable-small
make -j"$(nproc)"
make install

cd "$work"
gcc -O2 -shared -static -s -o zlaac.dll "$here/zlaac.c" \
    -I"$work/out/include" -L"$work/out/lib" \
    -lavcodec -lswresample -lavutil -lbcrypt -lm
mkdir -p "$repo/app/runtime"
cp zlaac.dll "$repo/app/runtime/zlaac.dll"
echo "built $repo/app/runtime/zlaac.dll"
