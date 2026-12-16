#!/bin/bash
# Back up Mica's two permanent signing keys (the "Mica Release" certificate and the Sparkle
# key, account "mica") into one encrypted disk image. Run it yourself in a terminal: macOS
# asks for Keychain access, then hdiutil asks for a new password for the image.
# Usage: scripts/backup-keys.sh [output.dmg]
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
OUT="${1:-$HOME/Downloads/Mica-keys-backup.dmg}"
GEN=target/sparkle/2.11.0/bin/generate_keys
SSL=/usr/bin/openssl
[ -e "$OUT" ] && { echo "$OUT already exists; move it first."; exit 1; }
[ -x "$GEN" ] || { echo "Missing $GEN (Sparkle 2.11.0 tools)."; exit 1; }
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
mkdir "$T/out" "$T/pem"

echo "macOS will ask to use your Keychain. Other apps' signing keys are skipped."
"$GEN" --account mica -x "$T/out/sparkle-mica-private-key" >/dev/null
export PW; PW=$($SSL rand -hex 24)
security export -k login.keychain-db -t identities -f pkcs12 -P "$PW" -o "$T/all.p12"
$SSL pkcs12 -in "$T/all.p12" -passin env:PW -nodes -out "$T/all.pem" 2>/dev/null

# `security export` cannot pick one identity, so keep only Mica's certificate and its key.
awk -v d="$T/pem" '/-----BEGIN/{n++; f=d"/"n".pem"} f{print > f} /-----END/{close(f); f=""}' "$T/all.pem"
for c in "$T"/pem/*.pem; do
  $SSL x509 -in "$c" -noout -subject 2>/dev/null | grep -Eq 'CN ?= ?Mica Release$' || continue
  want=$($SSL x509 -in "$c" -noout -pubkey)
  for k in "$T"/pem/*.pem; do
    [ "$($SSL pkey -in "$k" -pubout 2>/dev/null || true)" = "$want" ] &&
      cat "$k" "$c" > "$T/out/mica-release-identity.pem"
  done
done
[ -s "$T/out/mica-release-identity.pem" ] || { echo "Could not find the Mica Release key."; exit 1; }

echo "Now choose a password for the backup. Without it the backup is useless."
hdiutil create -quiet -encryption AES-256 -volname "Mica keys" -srcfolder "$T/out" "$OUT"
echo "Saved $OUT. Keep copies in two places off this Mac."
