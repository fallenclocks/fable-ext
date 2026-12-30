#!/bin/sh
# Tests the homepage arch and compiles them to docs/src/components/arch/arch.wasm. CI runs this too
# (.github/workflows/arch.yml). To move to a newer Blood, change the version and the checksum
# (from SHA256SUMS.txt on Blood's release page).
set -eu

version=0.0.28
linux_x86_64=6722f48ec0407017595c0539682077132385607710f1657e3766884a6483365b

cd "$(dirname "$0")"
export BLOOD_CALLS=off
blood=$(command -v blood || true)
case "$([ -z "$blood" ] || "$blood" --version)" in
  "blood $version" | "blood $version "*) ;;
  *)
    if [ "$(uname -sm)" != "Linux x86_64" ]; then
      echo "Install Blood $version first: https://github.com/anomalyco/blood" >&2
      exit 1
    fi
    tools="${XDG_CACHE_HOME:-$HOME/.cache}/fablex-blood/$version"
    if [ ! -x "$tools/blood" ]; then
      echo "Downloading Blood $version"
      temp=$(mktemp -d)
      trap 'rm -rf "$temp"' EXIT
      curl -fsSL --retry 3 -o "$temp/blood.tar.gz" \
        "https://github.com/anomalyco/blood/releases/download/v$version/blood-$version-linux-x86_64.tar.gz"
      echo "$linux_x86_64  $temp/blood.tar.gz" | sha256sum -c -
      mkdir -p "$tools"
      tar -xzf "$temp/blood.tar.gz" -C "$tools"
    fi
    blood="$tools/blood"
    ;;
esac

"$blood" check
"$blood" lint
"$blood" test
"$blood" build arch.root -o ../src/components/arch/arch.wasm --emit cdylib --target wasm32-unknown-unknown --opt 3
chmod 644 ../src/components/arch/arch.wasm
