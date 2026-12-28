#!/usr/bin/env bash
# Linux x86_64 编码器全家 + FFmpeg n9.0 + fftools 直调库全静态产线（对齐 mac/windows 配料）：
#   libjxl v0.11.1(SKCMS) / libaom v3.11.0 / x264 / x265 / lame 3.100 / opus v1.5.2 / libvpx v1.15.0 / FFmpeg n9.0
# 目标环境：Ubuntu 20.04（glibc 2.31 / GLIBCXX_3.4.28，与银河麒麟 V10 SP1 100% ABI 兼容）。
# 优先复用本仓 `build_cli/mac/src/` 已缓存的源码树（只读拷贝，绝不改动 mac 源码树），缺失时自动联机拉取。
# 幂等：prefix 已有产物自动跳过；FORCE=1 强制重建。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$ROOT/../.." && pwd)"
MAC_SRC="$REPO_ROOT/build_cli/mac/src"
SRC="$ROOT/src"
PREFIX="$ROOT/prefix"
JOBS="$(nproc)"

mkdir -p "$SRC" "$PREFIX/lib/pkgconfig"
[ "${FORCE:-0}" = "1" ] && rm -rf "$PREFIX" && mkdir -p "$PREFIX/lib/pkgconfig"

# 将 Ubuntu 20.04 系统静态基础库（zlib / bzip2 / lzma）复制到 prefix/lib，供 rust-core/build.rs 优先静态链入，
# 进一步削减目标麒麟机运行期动态库依赖面
for syslib in libz.a libbz2.a liblzma.a; do
  if [ -f "/usr/lib/x86_64-linux-gnu/$syslib" ] && [ ! -f "$PREFIX/lib/$syslib" ]; then
    cp "/usr/lib/x86_64-linux-gnu/$syslib" "$PREFIX/lib/$syslib"
  fi
done

# 克隆源码：若 mac/src 已缓存同名 git 仓则本地干净检出（零网速消耗），否则联机拉取
clone_or_seed() {
  local dest_name="$1"
  local mac_seed_name="$2"
  local remote_url="$3"
  local branch="${4:-}"
  local recursive="${5:-0}"
  local dest_dir="$SRC/$dest_name"

  if [ -d "$dest_dir" ]; then
    return 0
  fi
  if [ -d "$MAC_SRC/$mac_seed_name/.git" ] && [ "$recursive" = "0" ]; then
    echo "  ↪ 复用本地缓存源码：$mac_seed_name"
    git clone --local --no-hardlinks "$MAC_SRC/$mac_seed_name" "$dest_dir"
    return 0
  fi
  if [ -d "$MAC_SRC/$mac_seed_name" ] && [ "$recursive" = "1" ]; then
    echo "  ↪ 复用本地缓存源码（含子模块）：$mac_seed_name"
    cp -a "$MAC_SRC/$mac_seed_name" "$dest_dir"
    return 0
  fi
  if [ "$recursive" = "1" ]; then
    git clone --depth 1 ${branch:+--branch "$branch"} --recursive "$remote_url" "$dest_dir"
  else
    git clone --depth 1 ${branch:+--branch "$branch"} "$remote_url" "$dest_dir"
  fi
}

echo "═══ 1/8 libjxl v0.11.1（SKCMS 静态后端）═══"
if [ ! -f "$PREFIX/lib/libjxl_merged.a" ]; then
  clone_or_seed libjxl libjxl https://github.com/libjxl/libjxl.git v0.11.1 1
  rm -rf "$SRC/libjxl-build"
  cmake -S "$SRC/libjxl" -B "$SRC/libjxl-build" -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" -DCMAKE_INSTALL_LIBDIR=lib \
    -DJPEGXL_ENABLE_BENCHMARK=OFF -DJPEGXL_ENABLE_EXAMPLES=OFF -DJPEGXL_ENABLE_MANPAGES=OFF \
    -DJPEGXL_ENABLE_JNI=OFF -DJPEGXL_ENABLE_SJPEG=OFF -DJPEGXL_ENABLE_OPENEXR=OFF \
    -DJPEGXL_ENABLE_SKCMS=ON -DJPEGXL_ENABLE_PLUGINS=OFF -DJPEGXL_ENABLE_TCMALLOC=OFF \
    -DJPEGXL_ENABLE_DEVTOOLS=OFF -DJPEGXL_ENABLE_FUZZERS=OFF -DJPEGXL_ENABLE_TOOLS=OFF \
    -DBUILD_TESTING=OFF
  cmake --build "$SRC/libjxl-build" -j "$JOBS"
  cmake --install "$SRC/libjxl-build"

  # 物理合并 libjxl / libjxl_cms / libhwy / libbrotli* 为单一 libjxl_merged.a，彻底消除 GNU ld 单遍环引
  MERGE_DIR="$(mktemp -d)"
  for jxllib in libjxl libjxl_cms libhwy libbrotlienc libbrotlidec libbrotlicommon; do
    (cd "$MERGE_DIR" && ar x "$PREFIX/lib/$jxllib.a")
  done
  (cd "$MERGE_DIR" && shopt -s nullglob && ar rcs "$PREFIX/lib/libjxl_merged.a" *.o)
  rm -rf "$MERGE_DIR"

  sed -i 's/^Requires: .*$//' "$PREFIX/lib/pkgconfig/libjxl.pc"
  sed -i 's/^Libs: .*$//' "$PREFIX/lib/pkgconfig/libjxl.pc"
  echo "Libs: -L\${libdir} -ljxl_merged -lstdc++ -lm" >> "$PREFIX/lib/pkgconfig/libjxl.pc"
  sed -i 's/^Libs: .*$//' "$PREFIX/lib/pkgconfig/libjxl_threads.pc"
  echo "Libs: -L\${libdir} -ljxl_threads -ljxl_merged -lstdc++ -lpthread -lm" >> "$PREFIX/lib/pkgconfig/libjxl_threads.pc"
  echo "✓ libjxl + libjxl_merged.a"
else
  echo "✓ libjxl（缓存跳过）"
fi

echo "═══ 2/8 libaom v3.11.0 ═══"
if [ ! -f "$PREFIX/lib/libaom.a" ]; then
  clone_or_seed aom aom https://aomedia.googlesource.com/aom v3.11.0 0
  rm -rf "$SRC/aom-build"
  cmake -S "$SRC/aom" -B "$SRC/aom-build" -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" -DCMAKE_INSTALL_LIBDIR=lib \
    -DENABLE_TESTS=0 -DENABLE_EXAMPLES=0 -DENABLE_DOCS=0 -DENABLE_TOOLS=0 \
    -DENABLE_TEST_DATA=0 -DCONFIG_AV1_ENCODER=1
  cmake --build "$SRC/aom-build" -j "$JOBS"
  cmake --install "$SRC/aom-build"
  echo "✓ libaom"
else
  echo "✓ libaom（缓存跳过）"
fi

echo "═══ 3/8 libx264（GPL）═══"
if [ ! -f "$PREFIX/lib/libx264.a" ]; then
  clone_or_seed x264 x264 https://code.videolan.org/videolan/x264.git "" 0
  (cd "$SRC/x264" && ./configure --prefix="$PREFIX" --disable-shared --enable-static --disable-cli --enable-pic \
    && make -j "$JOBS" && make install)
  echo "✓ x264"
else
  echo "✓ x264（缓存跳过）"
fi

echo "═══ 4/8 libx265（GPL）═══"
if [ ! -f "$PREFIX/lib/libx265.a" ]; then
  clone_or_seed x265 x265 https://bitbucket.org/multicoreware/x265_git.git "" 0
  rm -rf "$SRC/x265/.git" "$SRC/x265-build"
  printf 'releasetag: 4.1\nreleasetagdistance: 0\nrepositorychangeset: zpackbuild\n' > "$SRC/x265/x265Version.txt"
  cmake -S "$SRC/x265/source" -B "$SRC/x265-build" -DCMAKE_BUILD_TYPE=Release \
    -DENABLE_SHARED=OFF -DENABLE_CLI=OFF -DENABLE_PIC=ON \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" -DCMAKE_INSTALL_LIBDIR=lib
  cmake --build "$SRC/x265-build" -j "$JOBS"
  cmake --install "$SRC/x265-build"
  echo "✓ x265"
else
  echo "✓ x265（缓存跳过）"
fi
if [ -f "$PREFIX/lib/libx265.a" ]; then
  cat > "$PREFIX/lib/pkgconfig/x265.pc" <<PC
prefix=$PREFIX
exec_prefix=\${prefix}
libdir=\${exec_prefix}/lib
includedir=\${prefix}/include

Name: x265
Description: H.265/HEVC video encoder
Version: 4.1
Libs: -L\${libdir} -lx265 -lstdc++ -lpthread -lm -ldl
Cflags: -I\${includedir}
PC
fi

echo "═══ 5/8 libmp3lame 3.100 ═══"
if [ ! -f "$PREFIX/lib/libmp3lame.a" ]; then
  if [ ! -d "$SRC/lame" ]; then
    mkdir -p "$SRC/lame"
    if [ -f "$MAC_SRC/lame.tar.gz" ]; then
      echo "  ↪ 复用本地缓存源码：lame.tar.gz"
      tar xzf "$MAC_SRC/lame.tar.gz" -C "$SRC/lame" --strip-components=1
    else
      curl -sL --retry 3 "https://sourceforge.net/projects/lame/files/lame/3.100/lame-3.100.tar.gz/download" -o "$SRC/lame.tar.gz"
      tar xzf "$SRC/lame.tar.gz" -C "$SRC/lame" --strip-components=1
    fi
  fi
  (cd "$SRC/lame" && CFLAGS="-O2 -fPIC" ./configure --prefix="$PREFIX" --disable-shared --enable-static \
    --disable-frontend --disable-dependency-tracking && make -j "$JOBS" && make install)
  echo "✓ lame"
else
  echo "✓ lame（缓存跳过）"
fi

echo "═══ 6/8 libopus v1.5.2 ═══"
if [ ! -f "$PREFIX/lib/libopus.a" ]; then
  clone_or_seed opus opus https://github.com/xiph/opus.git v1.5.2 0
  rm -rf "$SRC/opus-build"
  cmake -S "$SRC/opus" -B "$SRC/opus-build" -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" -DCMAKE_INSTALL_LIBDIR=lib \
    -DOPUS_BUILD_SHARED_LIBRARY=OFF -DBUILD_TESTING=OFF
  cmake --build "$SRC/opus-build" -j "$JOBS"
  cmake --install "$SRC/opus-build"
  echo "✓ opus"
else
  echo "✓ opus（缓存跳过）"
fi

echo "═══ 7/8 libvpx v1.15.0 ═══"
if [ ! -f "$PREFIX/lib/libvpx.a" ]; then
  clone_or_seed libvpx libvpx https://github.com/webmproject/libvpx.git v1.15.0 0
  (cd "$SRC/libvpx" && ./configure --prefix="$PREFIX" --disable-shared --enable-static \
    --disable-unit-tests --disable-examples --disable-tools --disable-docs --disable-install-docs \
    --enable-vp9-highbitdepth --enable-pic && make -j "$JOBS" && make install)
  echo "✓ libvpx"
else
  echo "✓ libvpx（缓存跳过）"
fi

echo "═══ 8/8 FFmpeg n9.0 + fftools 直调库 ═══"
clone_or_seed ffmpeg FFmpeg https://github.com/FFmpeg/FFmpeg.git n9.0 0
cd "$SRC/ffmpeg"
if [ ! -f "$PREFIX/lib/libavcodec.a" ] || [ ! -f "$PREFIX/lib/libzpack_ffmpeg_cli.a" ]; then
  export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig"
  if [ ! -f ffbuild/config.mak ] || [ "${FORCE:-0}" = "1" ]; then
    ./configure --prefix="$PREFIX" --disable-shared --enable-static \
      --pkg-config-flags="--static" \
      --disable-debug --disable-doc --disable-ffplay \
      --disable-xlib --disable-libxcb --disable-vaapi --disable-vdpau \
      --disable-alsa --disable-sndio --disable-sdl2 --disable-libdrm \
      --disable-vulkan --disable-nvenc --disable-nvdec --disable-cuvid --disable-ffnvcodec \
      --enable-libjxl --enable-libaom \
      --enable-gpl --enable-libx264 --enable-libx265 --enable-libmp3lame --enable-libopus --enable-libvpx \
      --enable-pthreads --enable-pic \
      --extra-cflags="-I$PREFIX/include -O2 -fPIC" \
      --extra-ldflags="-L$PREFIX/lib" \
      --extra-libs="-lpthread -lm -ldl"
  fi
  make -j "$JOBS"
  make install

  # 进程内直调库 libzpack_ffmpeg_cli.a（main 改名 zpack_ffmpeg_cli_main）
  CONFIG_FLAGS="$(grep -E "^(CFLAGS|CPPFLAGS)=" ffbuild/config.mak | sed "s/^[A-Z]*=//;s|\$(SRC_PATH)|$(pwd)|g" | tr '\n' ' ')"
  eval cc $CONFIG_FLAGS -I. -Dmain=zpack_ffmpeg_cli_main -Wno-error=missing-prototypes \
    -c fftools/ffmpeg.c -o fftools/ffmpeg_zpack.o
  SHARED_OBJS="$(ls fftools/*.o fftools/*/*.o | grep -vE '/(ffmpeg|ffprobe|ffplay)\.o$|ffplay_renderer|_zpack\.o$')"
  rm -f "$PREFIX/lib/libzpack_ffmpeg_cli.a"
  ar rcs "$PREFIX/lib/libzpack_ffmpeg_cli.a" fftools/ffmpeg_zpack.o $SHARED_OBJS
  nm --defined-only "$PREFIX/lib/libzpack_ffmpeg_cli.a" | grep " T zpack_ffmpeg_cli_main$" >/dev/null \
    || { echo "✗ zpack_ffmpeg_cli_main 符号缺失" >&2; exit 1; }
  echo "✓ ffmpeg 静态库族 + libzpack_ffmpeg_cli.a"
else
  echo "✓ ffmpeg 静态库族 + libzpack_ffmpeg_cli.a（缓存跳过）"
fi

# 铸 ffprobe 私有闭包直调库并跑完三条自检
bash "$ROOT/ffprobe_static.sh"
