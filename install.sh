#!/usr/bin/env sh
set -eu

REPO="${FCG_REPO:-TechDev009/fast-code-graph}"
VERSION="${FCG_VERSION:-latest}"
INSTALL_DIR="${FCG_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Darwin)
    case "$ARCH" in
      arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
      x86_64)        TARGET="x86_64-apple-darwin" ;;
      *) echo "Unsupported macOS architecture: $ARCH" >&2; exit 1 ;;
    esac
    ;;
  Linux)
    case "$ARCH" in
      x86_64|amd64)  TARGET="x86_64-unknown-linux-gnu" ;;
      aarch64|arm64) TARGET="aarch64-unknown-linux-gnu" ;;
      *) echo "Unsupported Linux architecture: $ARCH" >&2; exit 1 ;;
    esac
    ;;
  *)
    echo "Unsupported OS: $OS (on Windows, download the .zip from GitHub Releases or run 'cargo install fcg-cli')" >&2
    exit 1
    ;;
esac

case "$REPO" in
  *[!A-Za-z0-9._/-]*|""|*..*|/*|*/)
    echo "Invalid FCG_REPO format: $REPO" >&2
    exit 1
    ;;
esac
case "$VERSION" in
  *[!A-Za-z0-9._-]*|""|*..*)
    echo "Invalid FCG_VERSION format: $VERSION" >&2
    exit 1
    ;;
esac

ASSET="fcg-${TARGET}.tar.gz"
if [ "$VERSION" = "latest" ]; then
  BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
  BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Downloading ${ASSET} from ${BASE_URL}..."
curl --proto '=https' --tlsv1.2 -fsSL "${BASE_URL}/${ASSET}" -o "${TMP_DIR}/${ASSET}"
curl --proto '=https' --tlsv1.2 -fsSL "${BASE_URL}/SHA256SUMS.txt" -o "${TMP_DIR}/SHA256SUMS.txt"

EXPECTED="$(awk -v asset="$ASSET" '{sub(/\r$/, ""); if ($2 == asset || $2 == "*"asset) {print $1; exit}}' "${TMP_DIR}/SHA256SUMS.txt")"
if [ -z "$EXPECTED" ]; then
  echo "Checksum entry for ${ASSET} not found in SHA256SUMS.txt" >&2
  exit 1
fi

if command -v shasum >/dev/null 2>&1; then
  ACTUAL="$(shasum -a 256 "${TMP_DIR}/${ASSET}" | awk '{print $1}')"
elif command -v sha256sum >/dev/null 2>&1; then
  ACTUAL="$(sha256sum "${TMP_DIR}/${ASSET}" | awk '{print $1}')"
else
  echo "Neither shasum nor sha256sum found; cannot verify download." >&2
  exit 1
fi

if [ "$EXPECTED" != "$ACTUAL" ]; then
  echo "SHA-256 mismatch! expected=${EXPECTED} actual=${ACTUAL}" >&2
  exit 1
fi

# The checksums ship with the release, so they only catch corruption. The attestation proves
# the release workflow built the file. stdin is closed so `curl | sh` is not consumed.
if [ "${FCG_SKIP_ATTESTATION:-}" = "1" ]; then
  echo "Skipping the build attestation check (FCG_SKIP_ATTESTATION=1)." >&2
elif command -v gh >/dev/null 2>&1 &&
  gh attestation --help </dev/null >/dev/null 2>&1 &&
  gh auth status --hostname github.com </dev/null >/dev/null 2>&1; then
  if ! gh attestation verify "${TMP_DIR}/${ASSET}" --repo "$REPO" \
    --signer-workflow "${REPO}/.github/workflows/release.yml" </dev/null >/dev/null; then
    echo "Build attestation check failed for ${ASSET}; not installing." >&2
    echo "For a release published without attestations, set FCG_SKIP_ATTESTATION=1." >&2
    exit 1
  fi
  echo "Verified the build attestation."
elif [ "${FCG_REQUIRE_ATTESTATION:-}" = "1" ]; then
  echo "FCG_REQUIRE_ATTESTATION=1 needs a signed-in GitHub CLI (gh auth login)." >&2
  exit 1
else
  echo "Checksum verified only. Sign in to the GitHub CLI (gh) to also verify who built it." >&2
fi

mkdir -p "$INSTALL_DIR"
tar -xzf "${TMP_DIR}/${ASSET}" -C "$TMP_DIR"
install -m 755 "${TMP_DIR}/fcg" "${INSTALL_DIR}/fcg"

echo "Installed fcg to ${INSTALL_DIR}/fcg"
case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *) echo "Add ${INSTALL_DIR} to your PATH, e.g.: export PATH=\"${INSTALL_DIR}:\$PATH\"" ;;
esac
