#!/bin/bash
# Builds, signs, notarizes and publishes a Host Helper release from a fresh clone of main.
#   scripts/release-mac.sh               publish v<Cargo.toml version>
#   scripts/release-mac.sh --no-publish  build, sign and notarize this checkout into dist/; upload nothing
# The macOS download is a .pkg: one universal binary (Apple Silicon and Intel) signed with the
# HORIZN INC Developer ID Application identity, the launchd plist and the uninstaller, in a
# package signed with the Developer ID Installer identity, notarized and stapled. Publishing the
# release starts .github/workflows/release.yml, which attaches the Linux packages.
set -euo pipefail
repo=dgruhin-hrizn/dashledge-helper
identity='Developer ID Application: HORIZN INC (K5K2SPTZVV)'
installer='Developer ID Installer: HORIZN INC (K5K2SPTZVV)'
profile="${DASHLEDGE_NOTARY_PROFILE:-ember-notary}"
publish=1
[[ "${1:-}" == --no-publish ]] && publish=0
root="$(cd "$(dirname "$0")/.." && pwd)"

[[ "$(uname -s)" == Darwin ]] || { echo 'Run this on a Mac.' >&2; exit 1; }
security find-identity -v -p codesigning | grep -F "\"$identity\"" >/dev/null || { echo "Open a Mac Terminal with the $identity identity available." >&2; exit 1; }
security find-identity -v | grep -F "\"$installer\"" >/dev/null || { echo "Open a Mac Terminal with the $installer identity available." >&2; exit 1; }
xcrun notarytool history --keychain-profile "$profile" --output-format json >/dev/null
# Build with rustup's stable toolchain, which carries both Mac targets, even where another
# Rust (Homebrew's) comes first on PATH.
rustup target add --toolchain stable aarch64-apple-darwin x86_64-apple-darwin >/dev/null
PATH="$(dirname "$(rustup which --toolchain stable cargo)"):$PATH"
export PATH

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
if (( publish )); then
  gh auth status -h github.com >/dev/null
  git clone --quiet --single-branch --branch main "https://github.com/$repo.git" "$work/source"
  src="$work/source"
else
  src="$root"
fi
cd "$src"
version="$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["packages"][0]["version"])')"
tag="v$version"
sha="$(git rev-parse HEAD)"
if (( publish )); then
  if [[ "$(gh release view "$tag" -R "$repo" --json isDraft --jq .isDraft 2>/dev/null || true)" == false ]]; then
    echo "$tag is already published:" >&2
    gh release view "$tag" -R "$repo" --json url --jq .url
    exit 0
  fi
  remote_tag="$(git ls-remote origin "refs/tags/$tag^{}" "refs/tags/$tag" | awk 'NR==1{print $1}')"
  [[ -z "$remote_tag" || "$remote_tag" == "$sha" ]] || { echo "$tag already belongs to another revision." >&2; exit 1; }
fi

cargo test --locked
for target in aarch64-apple-darwin x86_64-apple-darwin; do
  cargo build --release --locked --target "$target"
done

# The package's files, as they land on disk.
payload="$work/payload"
mkdir -p "$payload/usr/local/bin" "$payload/usr/local/share/dashledge-helper" "$payload/Library/LaunchDaemons"
bin="$payload/usr/local/bin/dashledge-helper"
lipo -create -output "$bin" \
  target/aarch64-apple-darwin/release/dashledge-helper target/x86_64-apple-darwin/release/dashledge-helper
archs=" $(lipo -archs "$bin") "
[[ "$archs" == *" arm64 "* && "$archs" == *" x86_64 "* ]] || { echo "Not universal:$archs" >&2; exit 1; }
# Cargo's own strip step can fail quietly where rustup's rust-objcopy is broken; Apple's
# strip does it before signing.
/usr/bin/strip -x "$bin"
# Hardened runtime and a secure timestamp: both are required for notarization.
codesign --force --options runtime --timestamp --identifier com.dashledge.helper \
  --sign "$identity" "$bin"
codesign --verify --strict --verbose=2 "$bin"
"$bin" --version
install -m 0755 packaging/macos/uninstall.sh "$payload/usr/local/share/dashledge-helper/uninstall.sh"
install -m 0644 packaging/macos/com.dashledge.helper.plist "$payload/Library/LaunchDaemons/com.dashledge.helper.plist"
mkdir -p "$work/scripts"
install -m 0755 packaging/macos/preinstall.sh "$work/scripts/preinstall"
install -m 0755 packaging/macos/setup.sh "$work/scripts/postinstall"

asset="dashledge-helper-$tag-macos.pkg"
pkgbuild --root "$payload" --scripts "$work/scripts" --identifier com.dashledge.helper \
  --version "$version" --install-location / --ownership recommended \
  --sign "$installer" --timestamp "$work/$asset"
pkgutil --check-signature "$work/$asset"
xcrun notarytool submit "$work/$asset" --keychain-profile "$profile" --wait --output-format json > "$work/notary.json"
python3 -c 'import json,sys; s=json.load(open(sys.argv[1]))["status"]; sys.exit(0 if s=="Accepted" else "Apple did not accept the package: "+s)' "$work/notary.json"
# The ticket travels inside the package, so Gatekeeper needn't look it up online.
xcrun stapler staple "$work/$asset"
xcrun stapler validate "$work/$asset"
spctl --assess --type install -vv "$work/$asset"
(cd "$work" && shasum -a 256 "$asset" > "$asset.sha256")

if (( ! publish )); then
  mkdir -p "$root/dist"
  cp "$work/$asset" "$work/$asset.sha256" "$root/dist/"
  echo "Notarized $root/dist/$asset (not published)"
  exit 0
fi

[[ "$(git ls-remote origin refs/heads/main | awk '{print $1}')" == "$sha" ]] || { echo 'main advanced. Restart the release.' >&2; exit 1; }
if ! gh release view "$tag" -R "$repo" >/dev/null 2>&1; then
  gh release create "$tag" -R "$repo" --target "$sha" --title "Host Helper $version" --generate-notes --draft
fi
[[ "$(gh release view "$tag" -R "$repo" --json isDraft,targetCommitish --jq '.isDraft and (.targetCommitish == "'"$sha"'")')" == true ]]
gh release upload "$tag" -R "$repo" "$work/$asset" "$work/$asset.sha256" --clobber
gh release edit "$tag" -R "$repo" --draft=false --latest
gh release view "$tag" -R "$repo" --json url --jq .url
echo 'Publishing started "Release packages", which attaches the Linux packages in a few minutes.'
