#!/bin/sh
# Offline test of scripts/download_models.sh: a wrong checksum must be rejected,
# the real files must be accepted. Needs the models in MODELS_DIR (default: models).
set -eu

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SRC="${MODELS_DIR:-$ROOT/models}"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

for f in face_detection_yunet_2023mar.onnx face_recognition_sface_2021dec.onnx; do
  [ -f "$SRC/$f" ] || { echo "skip: $f not found in $SRC"; exit 0; }
  cp "$SRC/$f" "$TMP/$f"
done

VERIFY_ONLY=1 sh "$ROOT/scripts/download_models.sh" "$TMP" >/dev/null \
  || { echo "FAIL: valid files were rejected" >&2; exit 1; }

printf 'x' >> "$TMP/face_recognition_sface_2021dec.onnx"
if VERIFY_ONLY=1 sh "$ROOT/scripts/download_models.sh" "$TMP" >/dev/null 2>&1; then
  echo "FAIL: corrupted file was accepted" >&2
  exit 1
fi
echo "ok"
