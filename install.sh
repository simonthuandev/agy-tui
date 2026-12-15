#!/bin/sh
set -eu

REPO="simonthuandev/agy-tui"
BIN_NAME="agy-tui"
INSTALL_DIR="${AGY_TUI_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${AGY_TUI_VERSION:-latest}"
UNINSTALL=0

usage() {
    cat <<EOF
agy-tui installer (Linux x86_64 / aarch64)

Usage:
  install.sh [OPTIONS]

Options:
  -h, --help       Show this help message
  --uninstall      Remove installed binary from \$INSTALL_DIR

Environment variables:
  AGY_TUI_VERSION      Release tag to install (default: latest, e.g. v0.1.0)
  AGY_TUI_INSTALL_DIR  Destination directory (default: \$HOME/.local/bin)
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        -h|--help)
            usage
            exit 0
            ;;
        --uninstall)
            UNINSTALL=1
            shift
            ;;
        *)
            printf 'Error: Unknown option: %s\n' "$1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if [ "$UNINSTALL" -eq 1 ]; then
    TARGET_BIN="$INSTALL_DIR/$BIN_NAME"
    if [ -e "$TARGET_BIN" ] || [ -L "$TARGET_BIN" ]; then
        rm -f "$TARGET_BIN"
        printf 'Uninstalled %s\n' "$TARGET_BIN"
    else
        printf '%s is not installed at %s\n' "$BIN_NAME" "$TARGET_BIN"
    fi
    exit 0
fi

OS="$(uname -s)"
if [ "$OS" != "Linux" ]; then
    printf 'Error: %s only supports Linux (detected: %s).\n' "$BIN_NAME" "$OS" >&2
    exit 1
fi

ARCH="$(uname -m)"
case "$ARCH" in
    x86_64|amd64)
        TARGET="x86_64-unknown-linux-musl"
        ;;
    aarch64|arm64)
        TARGET="aarch64-unknown-linux-musl"
        ;;
    *)
        printf 'Error: Unsupported CPU architecture: %s\n' "$ARCH" >&2
        exit 1
        ;;
esac

if ! command -v curl >/dev/null 2>&1; then
    printf 'Error: curl is required to download release archives.\n' >&2
    exit 1
fi
if ! command -v tar >/dev/null 2>&1; then
    printf 'Error: tar is required to extract release archives.\n' >&2
    exit 1
fi

if [ "$VERSION" = "latest" ]; then
    EFFECTIVE_URL="$(curl -fsSL -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest")"
    TAG="${EFFECTIVE_URL##*/}"
    if [ -z "$TAG" ] || [ "$TAG" = "latest" ] || [ "$TAG" = "releases" ]; then
        printf 'Error: Could not resolve latest release tag for %s.\n' "$REPO" >&2
        exit 1
    fi
else
    case "$VERSION" in
        v*) TAG="$VERSION" ;;
        *) TAG="v${VERSION}" ;;
    esac
fi

ARCHIVE="${BIN_NAME}-${TAG}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"

TMP_DIR=""
cleanup() {
    if [ -n "$TMP_DIR" ] && [ -d "$TMP_DIR" ]; then
        rm -rf "$TMP_DIR"
    fi
}
trap cleanup EXIT INT TERM
TMP_DIR="$(mktemp -d)"

printf 'Downloading %s (%s)...\n' "$BIN_NAME" "$TAG"
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "$TMP_DIR/$ARCHIVE"
curl -fsSL "${BASE_URL}/SHA256SUMS.txt" -o "$TMP_DIR/SHA256SUMS.txt"

EXPECTED_SUM="$(awk -v name="$ARCHIVE" '$2 == name || $2 == ("*" name) { print $1; exit }' "$TMP_DIR/SHA256SUMS.txt")"
if [ -z "$EXPECTED_SUM" ]; then
    printf 'Error: Checksum entry for %s not found in SHA256SUMS.txt.\n' "$ARCHIVE" >&2
    exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL_SUM="$(sha256sum "$TMP_DIR/$ARCHIVE" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
    ACTUAL_SUM="$(shasum -a 256 "$TMP_DIR/$ARCHIVE" | awk '{print $1}')"
else
    printf 'Error: sha256sum (or shasum) is required to verify the download.\n' >&2
    exit 1
fi

if [ "$EXPECTED_SUM" != "$ACTUAL_SUM" ]; then
    printf 'Error: SHA-256 mismatch for %s\n  expected: %s\n  actual:   %s\n' "$ARCHIVE" "$EXPECTED_SUM" "$ACTUAL_SUM" >&2
    exit 1
fi

tar -xzf "$TMP_DIR/$ARCHIVE" -C "$TMP_DIR"

BIN_SRC=""
if [ -f "$TMP_DIR/$BIN_NAME" ]; then
    BIN_SRC="$TMP_DIR/$BIN_NAME"
else
    for candidate in "$TMP_DIR"/agy-tui-*/"$BIN_NAME"; do
        if [ -f "$candidate" ]; then
            BIN_SRC="$candidate"
            break
        fi
    done
fi

if [ -z "$BIN_SRC" ]; then
    printf 'Error: %s binary missing inside %s.\n' "$BIN_NAME" "$ARCHIVE" >&2
    exit 1
fi

mkdir -p "$INSTALL_DIR"
TMP_DEST="$INSTALL_DIR/.${BIN_NAME}.tmp.$$"
if command -v install >/dev/null 2>&1; then
    install -m 755 "$BIN_SRC" "$TMP_DEST"
else
    cp "$BIN_SRC" "$TMP_DEST"
    chmod 755 "$TMP_DEST"
fi
mv -f "$TMP_DEST" "$INSTALL_DIR/$BIN_NAME"

printf 'Installed %s %s -> %s/%s\n' "$BIN_NAME" "$TAG" "$INSTALL_DIR" "$BIN_NAME"

case ":${PATH:-}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
        printf '\nNote: %s is not in your PATH.\n' "$INSTALL_DIR"
        printf 'Add this to your shell config (~/.bashrc or ~/.zshrc):\n'
        printf '  export PATH="%s:$PATH"\n' "$INSTALL_DIR"
        ;;
esac
