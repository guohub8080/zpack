#!/usr/bin/env bash
# 下载官方 PaddleOCR PP-OCRv5-mobile 纯 Rust MNN 权重到 gitignore 的本地前缀目录：
#   build_cli/ocr/prefix/ppocrv5-mobile/{det.mnn,rec.mnn,dict.txt}
# 构建 `rust-core` 时 `build.rs` 自动检测到该目录，并将三份资产静态内嵌进单文件 `zpack`，
# 运行时纯内存加载（Model::from_bytes），零磁盘释盘、零第三方 DLL、零联网依赖。
#
# 用法：
#   bash build_cli/ocr/fetch_models.sh
#   ZPACK_HF_BASE="https://huggingface.co" bash build_cli/ocr/fetch_models.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TARGET_DIR="${ZPACK_OCR_MODEL_DIR:-$ROOT/build_cli/ocr/prefix/ppocrv5-mobile}"
HF_PRIMARY="${ZPACK_HF_BASE:-https://huggingface.co}"
HF_FALLBACK="https://hf-mirror.com"
REPO_PATH="byrizki/rusto-models/resolve/main/ppocrv5-mobile"

mkdir -p "$TARGET_DIR"

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print tolower($1)}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print tolower($1)}'
  else
    python3 -c "import hashlib, pathlib, sys; print(hashlib.sha256(pathlib.Path(sys.argv[1]).read_bytes()).hexdigest())" "$1"
  fi
}

fetch_asset() {
  local name="$1"
  local expected_sha="$2"
  local dst="$TARGET_DIR/$name"
  local tmp="$dst.part"

  if [ -f "$dst" ]; then
    local actual
    actual="$(sha256_file "$dst")"
    if [ "$actual" = "$expected_sha" ]; then
      echo "✓ $name 已就绪（SHA-256 校验通过）"
      return 0
    fi
    echo "! $name 校验不匹配（期望 $expected_sha，实测 $actual），重新下载…"
  fi

  rm -f "$tmp"
  echo "↓ 下载 ppocrv5-mobile/$name …"
  if ! curl -fSL --connect-timeout 15 --max-time 300 -o "$tmp" "$HF_PRIMARY/$REPO_PATH/$name"; then
    echo "  主站不可达，切换镜像 $HF_FALLBACK …"
    curl -fSL --connect-timeout 15 --max-time 300 -o "$tmp" "$HF_FALLBACK/$REPO_PATH/$name"
  fi

  local got
  got="$(sha256_file "$tmp")"
  if [ "$got" != "$expected_sha" ]; then
    rm -f "$tmp"
    echo "✗ $name SHA-256 校验失败：期望 $expected_sha，实测 $got" >&2
    exit 1
  fi
  mv -f "$tmp" "$dst"
  echo "✓ $name 下载并校验完成"
}

fetch_asset "det.mnn"  "321559f81431480e5a540a260eafeb97a67819c32e8b914e744cfa97b6119e55"
fetch_asset "rec.mnn"  "75484ec5ba4206e62d96a087ad9ef5cd05ed967877b1447fb6a4c8680ef4fa5b"
fetch_asset "dict.txt" "d1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b"

echo "✓ PP-OCRv5-mobile 模型已全部就绪：$TARGET_DIR"
