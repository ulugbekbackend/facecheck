#!/bin/sh
# Downloads the face models (OpenCV Zoo) and verifies their sha256.
# Usage: scripts/download_models.sh [target_dir]   (default: models)
set -eu

DIR="${1:-models}"
BASE="https://github.com/opencv/opencv_zoo/raw/main/models"

YUNET="face_detection_yunet_2023mar.onnx"
YUNET_SHA="8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4"
SFACE="face_recognition_sface_2021dec.onnx"
SFACE_SHA="0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79"

mkdir -p "$DIR"

# fetch <file> <url> <expected_sha256>
fetch() {
  file="$DIR/$1"
  if [ -f "$file" ] && [ "$(sha256sum "$file" | cut -d' ' -f1)" = "$3" ]; then
    echo "ok (cached): $1"
    return 0
  fi
  echo "downloading: $1"
  curl -fsSL --retry 3 -o "$file.tmp" "$2"
  actual="$(sha256sum "$file.tmp" | cut -d' ' -f1)"
  if [ "$actual" != "$3" ]; then
    rm -f "$file.tmp"
    echo "sha256 mismatch for $1" >&2
    exit 1
  fi
  mv "$file.tmp" "$file"
  echo "ok: $1"
}

# VERIFY_ONLY=1 checks existing files without any network access.
if [ "${VERIFY_ONLY:-0}" = "1" ]; then
  for pair in "$YUNET:$YUNET_SHA" "$SFACE:$SFACE_SHA"; do
    name="${pair%%:*}"; sha="${pair##*:}"
    [ -f "$DIR/$name" ] || { echo "missing: $name" >&2; exit 1; }
    [ "$(sha256sum "$DIR/$name" | cut -d' ' -f1)" = "$sha" ] || { echo "sha256 mismatch for $name" >&2; exit 1; }
    echo "ok: $name"
  done
  exit 0
fi

fetch "$YUNET" "$BASE/face_detection_yunet/$YUNET" "$YUNET_SHA"
fetch "$SFACE" "$BASE/face_recognition_sface/$SFACE" "$SFACE_SHA"
