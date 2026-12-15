# shellcheck shell=bash disable=SC2034
# Sourced by bundle.sh and installers.sh. Notarize with a Keychain profile
# locally, or with an App Store Connect API key in CI. Sets notarize and notary_auth.
: "${LICHTSAAL_NOTARY_PROFILE:=}" "${LICHTSAAL_NOTARY_KEY:=}" "${LICHTSAAL_NOTARY_KEY_ID:=}" "${LICHTSAAL_NOTARY_ISSUER:=}"
notarize=
notary_auth=()
if [[ -n "$LICHTSAAL_NOTARY_PROFILE" ]]; then
    notarize=1
    notary_auth=(--keychain-profile "$LICHTSAAL_NOTARY_PROFILE")
elif [[ -n "$LICHTSAAL_NOTARY_KEY" ]]; then
    notarize=1
    notary_auth=(--key "$LICHTSAAL_NOTARY_KEY" --key-id "$LICHTSAAL_NOTARY_KEY_ID" --issuer "$LICHTSAAL_NOTARY_ISSUER")
fi
