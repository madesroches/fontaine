#!/usr/bin/env bash
# android-sign.sh <apk>: signs the APK in place with apksigner and verifies the result.
# Reads ANDROID_KEYSTORE_BASE64, ANDROID_KEYSTORE_PASSWORD and ANDROID_KEY_ALIAS from the
# environment, so the calling step keeps the secret mapping where a reviewer sees it.
set -euo pipefail

apk="${1:?usage: android-sign.sh <apk>}"
[ -n "${ANDROID_KEYSTORE_BASE64:-}" ] || { echo "::error::ANDROID_KEYSTORE_BASE64 is empty"; exit 1; }
[ -n "${ANDROID_KEY_ALIAS:-}" ] || { echo "::error::ANDROID_KEY_ALIAS is empty"; exit 1; }
: "${ANDROID_KEYSTORE_PASSWORD:?ANDROID_KEYSTORE_PASSWORD is empty}"

keystore="$(umask 077 && mktemp)"
trap 'rm -f "$keystore"' EXIT
printf '%s' "$ANDROID_KEYSTORE_BASE64" | base64 -d > "$keystore"
tools="$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -n 1)"
signed="${apk%.apk}.signed.apk"
# No v4 .idsig sidecar: release-verify.sh rejects unrecognised files in the asset dir.
"$tools/apksigner" sign --ks "$keystore" --ks-key-alias "$ANDROID_KEY_ALIAS" \
  --v4-signing-enabled false \
  --ks-pass env:ANDROID_KEYSTORE_PASSWORD --out "$signed" "$apk"
"$tools/apksigner" verify "$signed"
mv "$signed" "$apk"
