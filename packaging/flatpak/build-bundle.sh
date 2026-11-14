#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
MANIFEST="${REPO_ROOT}/packaging/flatpak/io.github.nnoidea.Netwerk.json"
BUILD_ROOT="${REPO_ROOT}/_build"
APP_DIR="${BUILD_ROOT}/flatpak-app"
REPO_DIR="${BUILD_ROOT}/flatpak-repo"

for tool in cargo flatpak python3; do
    if ! command -v "${tool}" >/dev/null 2>&1; then
        echo "error: required tool '${tool}' was not found in PATH" >&2
        exit 1
    fi
done

mapfile -t META < <(python3 -c '
import json, sys
with open(sys.argv[1], "r", encoding="utf-8") as f:
    m = json.load(f)
print(m["app-id"])
print(m["runtime"])
print(m["runtime-version"])
print(m["command"])
for arg in m["finish-args"]:
    print(arg)
' "${MANIFEST}")

APP_ID="${META[0]}"
RUNTIME="${META[1]}"
RUNTIME_VERSION="${META[2]}"
COMMAND="${META[3]}"
FINISH_ARGS=("${META[@]:4}")
APP_BRANCH="${FLATPAK_BRANCH:-stable}"
RUNTIME_REPO_URL="https://dl.flathub.org/repo/flathub.flatpakrepo"
REPO_DIR="${FLATPAK_EXPORT_REPO:-${REPO_DIR}}"
BUNDLE_PATH="${BUILD_ROOT}/${APP_ID}.flatpak"

if ! flatpak info "${RUNTIME}//${RUNTIME_VERSION}" >/dev/null 2>&1; then
    echo "error: Flatpak runtime ${RUNTIME}//${RUNTIME_VERSION} is not installed." >&2
    echo "Install it with: flatpak install flathub ${RUNTIME}//${RUNTIME_VERSION}" >&2
    exit 1
fi

echo "==> Building release binary (${APP_ID})"
cargo build --manifest-path "${REPO_ROOT}/Cargo.toml" --release --locked

echo "==> Staging sandboxed Flatpak app (${RUNTIME}//${RUNTIME_VERSION})"
rm -rf "${APP_DIR}" "${REPO_DIR}" "${BUNDLE_PATH}"
mkdir -p "${BUILD_ROOT}"

flatpak build-init "${APP_DIR}" "${APP_ID}" "${RUNTIME}" "${RUNTIME}" "${RUNTIME_VERSION}"

install -Dm755 "${REPO_ROOT}/target/release/${COMMAND}" \
    "${APP_DIR}/files/bin/${COMMAND}"
install -Dm644 "${REPO_ROOT}/data/${APP_ID}.desktop" \
    "${APP_DIR}/files/share/applications/${APP_ID}.desktop"
install -Dm644 "${REPO_ROOT}/data/${APP_ID}.metainfo.xml" \
    "${APP_DIR}/files/share/metainfo/${APP_ID}.metainfo.xml"
install -Dm644 "${REPO_ROOT}/data/icons/hicolor/scalable/apps/${APP_ID}.svg" \
    "${APP_DIR}/files/share/icons/hicolor/scalable/apps/${APP_ID}.svg"

flatpak build-finish --command="${COMMAND}" "${FINISH_ARGS[@]}" "${APP_DIR}"

EXPORT_ARGS=(--disable-sandbox)
if [ -n "${FLATPAK_GPG_SIGN:-}" ]; then
    EXPORT_ARGS+=(--gpg-sign="${FLATPAK_GPG_SIGN}")
fi
if [ -n "${FLATPAK_GPG_HOMEDIR:-}" ]; then
    EXPORT_ARGS+=(--gpg-homedir="${FLATPAK_GPG_HOMEDIR}")
fi

flatpak build-export "${EXPORT_ARGS[@]}" "${REPO_DIR}" "${APP_DIR}" "${APP_BRANCH}"

BUNDLE_ARGS=(--runtime-repo="${RUNTIME_REPO_URL}")
if [ -n "${FLATPAK_REPO_URL:-}" ] && [ -n "${FLATPAK_GPG_PUBKEY:-}" ]; then
    BUNDLE_ARGS+=(--repo-url="${FLATPAK_REPO_URL}" --gpg-keys="${FLATPAK_GPG_PUBKEY}")
fi

flatpak build-bundle "${BUNDLE_ARGS[@]}" "${REPO_DIR}" "${BUNDLE_PATH}" "${APP_ID}" "${APP_BRANCH}"

echo "==> Created Flatpak bundle: ${BUNDLE_PATH}"
