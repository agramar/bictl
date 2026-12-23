#!/bin/sh
# Installs or updates bictl on macOS and Linux:
#
#   curl -fsSL https://raw.githubusercontent.com/agramar/bictl/main/install/install.sh | sh
#
# BICTL_VERSION       a version such as v0.1.0 instead of the latest one
# BICTL_INSTALL_DIR   the directory of the program instead of ~/.local/bin
# BICTL_DOWNLOAD_URL  a mirror that has the archives and SHA256SUMS
set -eu

fail() {
    echo "bictl: $*" >&2
    exit 1
}

# Everything is in a function, so that nothing runs if the download of this script stops halfway.
main() {
    case "$(uname -s)" in
        Darwin) os=macos ;;
        Linux) os=linux ;;
        *) fail "there is no download for $(uname -s); see https://github.com/agramar/bictl#install" ;;
    esac
    case "$(uname -m)" in
        x86_64 | amd64) arch=x64 ;;
        arm64 | aarch64) arch=arm64 ;;
        *) fail "there is no download for $(uname -m) processors; see https://github.com/agramar/bictl#install" ;;
    esac
    # A shell that runs under Rosetta reports an Intel processor.
    if [ "$os" = macos ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then
        arch=arm64
    fi

    releases=https://github.com/agramar/bictl/releases
    if [ -n "${BICTL_DOWNLOAD_URL:-}" ]; then
        url=${BICTL_DOWNLOAD_URL%/}
    elif [ -n "${BICTL_VERSION:-}" ]; then
        url=$releases/download/v${BICTL_VERSION#v}
    else
        url=$releases/latest/download
    fi
    dir=${BICTL_INSTALL_DIR:-$HOME/.local/bin}
    name=bictl-$os-$arch

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM

    echo "Downloading $url/$name.tar.gz"
    fetch "$url/$name.tar.gz" "$tmp/$name.tar.gz"
    fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS"
    want=$(awk -v f="$name.tar.gz" '$2 == f || $2 == "*" f { print $1 }' "$tmp/SHA256SUMS")
    [ -n "$want" ] || fail "SHA256SUMS does not list $name.tar.gz"
    [ "$(sha256 "$tmp/$name.tar.gz")" = "$want" ] || fail "the checksum of $name.tar.gz is wrong; nothing was installed"

    tar -xzf "$tmp/$name.tar.gz" -C "$tmp"
    mkdir -p "$dir"
    # Renaming replaces the program in one step, also while it is running.
    cp "$tmp/$name/bictl" "$dir/.bictl.new"
    chmod 755 "$dir/.bictl.new"
    mv -f "$dir/.bictl.new" "$dir/bictl"

    echo "Installed $("$dir/bictl" --version) to $dir/bictl"
    case ":$PATH:" in
        *":$dir:"*) ;;
        *)
            echo "$dir is not on your PATH. Add this line to the startup file of your shell, such as ~/.zshrc or ~/.bashrc:"
            echo "  export PATH=\"$dir:\$PATH\""
            ;;
    esac
}

fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --retry 3 -o "$2" "$1" || fail "could not download $1"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$2" "$1" || fail "could not download $1"
    else
        fail "curl or wget is needed"
    fi
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    else
        shasum -a 256 "$1" | cut -d ' ' -f 1
    fi
}

main
