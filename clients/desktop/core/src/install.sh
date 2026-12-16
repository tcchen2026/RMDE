# SPDX-License-Identifier: Apache-2.0
# Run by the first SSH connection. Only the client can approve an upload.
set -eu
fail() { echo "RMDE: $*" >&2; exit 1; }
[ "$(uname -s -m)" = "Linux x86_64" ] || fail "The bundled server requires Linux x86-64."
case "$HOME" in /*) ;; *) fail "Invalid home directory." ;; esac
dir="$HOME/.rmde"
bin="$dir/rmde-server"
check_dir() {
    [ ! -L "$dir" ] && [ -d "$dir" ] && [ "$(stat -c %u "$dir")" = "$(id -u)" ] ||
        fail "~/.rmde must be a directory owned by your account."
    case "$(stat -c %a "$dir")" in
        *[2367]?|*[2367]) fail "~/.rmde must not be writable by other users." ;;
    esac
}
if [ -e "$dir" ] || [ -L "$dir" ]; then check_dir; fi
[ ! -L "$bin" ] || fail "Refusing a symbolic link at ~/.rmde/rmde-server."
expected="$3 $4"
if [ -e "$bin" ]; then
    [ -f "$bin" ] || fail "~/.rmde/rmde-server must be a regular file."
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
head -c "$1" >/dev/null
printf %s "$request"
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
head -c "$2" | gzip -dc > "$tmp" || fail "Incomplete server upload."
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
