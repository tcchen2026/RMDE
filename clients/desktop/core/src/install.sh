# SPDX-License-Identifier: Apache-2.0
# shellcheck shell=sh
# Run by the first SSH connection. Only the client can approve an upload.
set -eu
fail() { echo "RMDE: $*" >&2; exit 1; }
# Select a static Linux executable using the remote kernel's machine type.
# The ARMv6 hard-float build also runs on later little-endian 32-bit ARM.
case "$(uname -s -m)" in
    "Linux x86_64"|"Linux amd64") arch=x64 ;;
    "Linux armv6l"|"Linux armv7l"|"Linux armv8l"|"Linux armhf") arch=armv6 ;;
    "Linux aarch64"|"Linux arm64") arch=arm64 ;;
    *) fail "The bundled servers require Linux on x64, ARMv6 hard-float or ARM64." ;;
esac
hello=$1
shift
# Each group holds the architecture, gzip length, CRC and executable length.
while [ "$#" -ge 4 ] && [ "$1" != "$arch" ]; do shift 4; done
[ "$#" -ge 4 ] || fail "No bundled server for $arch."
size=$2
case "$HOME" in /*) ;; *) fail "Invalid home directory." ;; esac
dir="$HOME/.rmde"
bin="$dir/rmde-server"
check_dir() {
    [ ! -L "$dir" ] && [ -d "$dir" ] && [ "$(stat -c %u "$dir")" = "$(id -u)" ] ||
        fail "Your account must own the directory ~/.rmde."
    case "$(stat -c %a "$dir")" in
        *[2367]?|*[2367]) fail "Other users must not have write access to ~/.rmde." ;;
    esac
}
if [ -e "$dir" ] || [ -L "$dir" ]; then check_dir; fi
[ ! -L "$bin" ] || fail "Refusing a symbolic link at ~/.rmde/rmde-server."
expected="$3 $4"
if [ -e "$bin" ]; then
    [ -f "$bin" ] || fail "Expected a regular file at ~/.rmde/rmde-server."
    previous=$(cksum < "$bin")
    if [ "$previous" = "$expected" ] && [ -x "$bin" ]; then
        exec "$bin" serve-stdio
    fi
    request=RMU1
    if [ -x "$bin" ]; then
        version=$("$bin" --version </dev/null 2>/dev/null | head -c 256 | head -n 1)
        case "$version" in "rmde-server "*) request=RMV1 ;; esac
    fi
else
    request=RMI1
fi
# On a cache hit the server reads HELLO directly, without an extra round trip.
# On a miss consume that HELLO and wait for explicit consent before writing.
head -c "$hello" >/dev/null
printf '%s%s\n' "$request" "$arch"
if [ "$request" = RMV1 ]; then printf '%s\n' "$version"; fi
answer=$(head -c 1)
if [ "$request" = RMV1 ] && [ "$answer" = "=" ]; then
    exec "$bin" serve-stdio
fi
[ "$answer" = "+" ] || exit 1
umask 077
mkdir -p "$dir"
check_dir
tmp=$(mktemp "$dir/.rmde-server.XXXXXXXX")
trap 'rm -f "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
head -c "$size" | gzip -dc > "$tmp" || fail "Incomplete server upload."
[ "$(cksum < "$tmp")" = "$expected" ] || fail "Server verification failed."
chmod 700 "$tmp"
if [ "$request" = RMI1 ]; then
    ln -T "$tmp" "$bin" || fail "Server appeared during installation. Reconnect."
    rm -f "$tmp"
else
    [ ! -L "$bin" ] && [ -f "$bin" ] && [ "$(cksum < "$bin")" = "$previous" ] ||
        fail "Server changed during the update. Reconnect."
    mv -T "$tmp" "$bin"
fi
trap - EXIT HUP INT TERM
exec "$bin" serve-stdio
