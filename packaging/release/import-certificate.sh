#!/bin/bash
# CI only: put the Developer ID certificates in a throwaway keychain and export
# the signing identities and notarization key for packaging/macos/bundle.sh and
# installers.sh. The .p12 holds both the Developer ID Application and the
# Developer ID Installer certificate with their private keys.
# Needs MACOS_CERTIFICATE_P12 (base64), MACOS_CERTIFICATE_PASSWORD, APPLE_API_KEY
# (.p8 contents), APPLE_API_KEY_ID, APPLE_API_ISSUER_ID, RUNNER_TEMP and GITHUB_ENV.
set -euo pipefail
missing=()
for name in MACOS_CERTIFICATE_P12 MACOS_CERTIFICATE_PASSWORD APPLE_API_KEY APPLE_API_KEY_ID APPLE_API_ISSUER_ID; do
    [[ -n "${!name:-}" ]] || missing+=("$name")
done
if (( ${#missing[@]} )); then
    echo "::error::Add these repository secrets before releasing: ${missing[*]}"
    exit 1
fi
keychain="$RUNNER_TEMP/lichtsaal-signing.keychain-db"
password=$(openssl rand -hex 24)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 21600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
printf '%s' "$MACOS_CERTIFICATE_P12" | base64 --decode > "$RUNNER_TEMP/certificate.p12"
security import "$RUNNER_TEMP/certificate.p12" -k "$keychain" -P "$MACOS_CERTIFICATE_PASSWORD" \
    -T /usr/bin/codesign -T /usr/bin/security
rm -f "$RUNNER_TEMP/certificate.p12"
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
# Keep the login keychain searchable for system certificates.
existing=$(security list-keychains -d user | tr -d '"' | xargs)
# shellcheck disable=SC2086
security list-keychains -d user -s "$keychain" $existing
identity=$(security find-identity -v -p codesigning "$keychain" | awk -F '"' '/Developer ID Application/ {print $2; exit}')
if [[ -z "$identity" ]]; then
    echo "::error::MACOS_CERTIFICATE_P12 has no Developer ID Application identity"
    exit 1
fi
installer=$(security find-identity -v "$keychain" | awk -F '"' '/Developer ID Installer/ {print $2; exit}')
if [[ -z "$installer" ]]; then
    echo "::error::MACOS_CERTIFICATE_P12 has no Developer ID Installer identity. Export both Developer ID certificates into one .p12."
    exit 1
fi
key="$RUNNER_TEMP/AuthKey_$APPLE_API_KEY_ID.p8"
printf '%s\n' "$APPLE_API_KEY" > "$key"
chmod 600 "$key"
{
    echo "LICHTSAAL_SIGN_IDENTITY=$identity"
    echo "LICHTSAAL_INSTALLER_IDENTITY=$installer"
    echo "LICHTSAAL_NOTARY_KEY=$key"
    echo "LICHTSAAL_NOTARY_KEY_ID=$APPLE_API_KEY_ID"
    echo "LICHTSAAL_NOTARY_ISSUER=$APPLE_API_ISSUER_ID"
} >> "$GITHUB_ENV"
echo "Signing apps as $identity and installers as $installer"
