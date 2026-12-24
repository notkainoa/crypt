#!/bin/sh
# Install Crypt for the current user: a desktop or a headless systemd service.
set -eu

die() { printf '%s\n' "$*" >&2; exit 1; }
mode=install
host=; files=; yes=no
usage() { die 'Usage: install-linux.sh [--server [--host NAME] [--yes] [--file-credentials | --keyring-only] | --uninstall]'; }
while [ "$#" -gt 0 ]; do
    case $1 in
        --server|--uninstall) [ "$mode" = install ] || usage; mode=${1#--} ;;
        --host) [ "$#" -ge 2 ] && [ -n "$2" ] || die 'Pass a DNS hostname with --host NAME.'; host=$2; shift ;;
        --yes) yes=yes ;;
        --file-credentials) files=yes ;;
        --keyring-only) files=no ;;
        *) usage ;;
    esac
    shift
done
[ "$mode" = server ] || { [ -z "$host$files" ] && [ "$yes" = no ]; } || usage
case $(uname -sm) in
    'Linux x86_64') arch=x64 ;;
    'Linux aarch64') arch=arm64 ;;
    *) die 'Crypt runs on x86_64 and arm64 Linux.' ;;
esac

data=${XDG_DATA_HOME:-$HOME/.local/share}
config=${XDG_CONFIG_HOME:-$HOME/.config}
bin=$HOME/.local/bin
root=$data/crypt
app=$root/app
id=me.kainoa.aplos
profile=$data/$id/profile
gui=$app/usr/bin/inbox
ctl=$app/usr/bin/inboxctl
menu=$data/applications/$id.desktop
icon=$data/icons/hicolor/512x512/apps/$id.png
unit=$config/systemd/user/$id.service
autostart=$config/autostart/$id.service.desktop
mark='# Installed by the Crypt per-user installer.'
for dir in "$HOME" "$data" "$config"; do
    case $dir in /*) ;; *) die "Expected an absolute path: $dir" ;; esac
    if printf '%s' "$dir" | LC_ALL=C grep -q '[[:cntrl:]]' || [ "$(printf '%s' "$dir" | wc -l)" -ne 0 ]; then
        die 'The install path contains a control character.'
    fi
done

# Lock the parent: it survives uninstall. The detached service must not inherit the lock.
mkdir -p "$data"
exec 9<"$data"
flock -x 9
[ ! -L "$root" ] || die "Unknown install at $root"
old=$(readlink "$app" || :)
case "$old" in
    .app.????????)
        case "$old" in */*) die "Unknown install at $app" ;; esac
        if [ -L "$root/$old" ] || ! grep -Fqx "$mark" "$app/service" 2>/dev/null; then
            die "Unknown install at $app"
        fi ;;
    '') [ ! -e "$app" ] || die "Unknown install at $app" ;;
    *) die "Unknown install at $app" ;;
esac
if [ "$mode" = uninstall ] && [ -z "$old" ]; then
    printf "Crypt isn't installed here. Your mail stays in %s\n" "$profile"
    exit 0
fi
check_link() {
    if [ -e "$1" ] || [ -L "$1" ]; then
        [ "$(readlink "$1" || :)" = "$2" ] || die "Another install owns $1; leaving it alone."
    fi
}
link() { [ -L "$2" ] || ln -s "$1" "$2"; }
check_link "$bin/inbox" "$gui"
check_link "$bin/inboxctl" "$ctl"
check_link "$icon" "$app/usr/share/icons/hicolor/512x512/apps/$id.png"
for entry in "$menu" "$unit" "$autostart"; do
    if [ -e "$entry" ] || [ -L "$entry" ]; then
        if [ ! -f "$entry" ] || [ -L "$entry" ] || ! grep -Fqx "$mark" "$entry"; then
            die "Another install owns $entry; leaving it alone."
        fi
    fi
done
# A cloud-init or root-run shell may have no login environment, even for a running user manager.
if [ -z "${XDG_RUNTIME_DIR:-}" ] && [ -d "/run/user/$(id -u)" ]; then
    XDG_RUNTIME_DIR=/run/user/$(id -u); export XDG_RUNTIME_DIR
fi
manager=no
if systemctl --user show-environment >/dev/null 2>&1; then manager=yes; fi
# A server install must be able to start after reboot with no graphical or SSH login.
if [ "$mode" = install ] && [ -f "$app/server" ]; then mode=server; fi
# Set up boot after collecting answers, without starting a polkit conversation.
enable_boot() {
    if [ "$(loginctl show-user "$(id -u)" -p Linger --value 2>/dev/null || :)" != yes ]; then
        loginctl --no-ask-password enable-linger "$(id -un)" 2>/dev/null ||
            die 'To allow startup at boot, run sudo loginctl enable-linger "$(id -un)", then rerun the installer.'
    fi
    XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}; export XDG_RUNTIME_DIR
    i=0
    until systemctl --user show-environment >/dev/null 2>&1; do
        i=$((i + 1)); [ "$i" -lt 40 ] || die 'The systemd user manager is unavailable; install dbus-user-session and reconnect.'
        sleep 0.25
    done
    manager=yes
}
# An upgrade stops the old service with the new download's inboxctl, never a program already on
# disk; uninstall has only the installed one.
stop() {
    stopper=${1:-$ctl}
    if [ -x "$stopper" ]; then "$stopper" --profile "$profile" service stop >/dev/null; fi
    if [ -f "$unit" ] && [ "$manager" = yes ]; then
        systemctl --user disable --now --quiet "$id.service"
    fi
}
refresh_menu() {
    if command -v update-desktop-database >/dev/null; then
        update-desktop-database -q "$data/applications" || :
    fi
}
if [ "$mode" = uninstall ]; then
    stop
    rm -f "$bin/inbox" "$bin/inboxctl" "$icon" "$menu" "$autostart" "$unit" \
        "$config/systemd/user/default.target.wants/$id.service" "$app"
    if [ "$manager" = yes ]; then systemctl --user daemon-reload; fi
    rm -rf -- "${root:?}/${old:?}"
    rmdir "$root" 2>/dev/null || :
    refresh_menu
    printf 'Crypt and its background service are uninstalled.\nYour mail stays in %s\n' "$profile"
    exit 0
fi

from=${CRYPT_FROM:-https://github.com/anomalyco/crypt/releases/latest/download}
fetch() {
    case $from in
        https://*) curl -fsSL --proto '=https' --proto-redir '=https' --connect-timeout 15 --max-time 300 -o "$2" "${from%/}/$1" ;;
        *://*) die 'CRYPT_FROM must be a folder or an https URL.' ;;
        *) cp -- "$from/$1" "$2" ;;
    esac
}
mkdir -p "$root"
stage=$(mktemp -d "$root/.app.XXXXXXXX")
release=${stage##*/}
cleanup() {
    if [ "$(readlink "$app" || :)" != "$release" ]; then rm -rf -- "$stage"; fi
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
desktop=usr/share/applications/$id.desktop
png=usr/share/icons/hicolor/512x512/apps/$id.png
if [ "$mode" = server ] && [ -z "${CRYPT_FROM:-}" ]; then
    channel=${CRYPT_CHANNEL:-stable}
    case $channel in stable|dev) ;; *) die 'Unknown release channel.' ;; esac
    curl -fsSL --proto '=https' --proto-redir '=https' --max-time 60 "https://anoma.ly/release/crypt/desktop/$channel/linux-install" -o "$stage/download"
    grep -q '^# server-download-v1:' "$stage/download" || die 'This channel does not have the server installer yet.'
    bash "$stage/download" --server-download "$stage" || die 'Could not verify the signed Crypt server release.'
    if [ -f "$app/build" ] && [ "$(cat "$stage/build")" -lt "$(cat "$app/build")" ]; then die 'Keeping the newer installed server.'; fi
    # Extract only service code and web assets. dpkg never installs desktop dependencies or runs package hooks.
    dpkg-deb --fsys-tarfile "$stage/server.deb" | tar -xf - -C "$stage" ./usr/bin/inboxctl ./usr/share/crypt/web
    rm "$stage/server.deb" "$stage/download" "$stage/update.json" "$stage/update.der" "$stage/update.sig"
else
    name=Crypt-linux-$arch.tar.gz
    fetch SHA256SUMS "$stage/SHA256SUMS"
    fetch "$name" "$stage/$name"
    hash=$(awk -v name="$name" '$2 == name { print $1 }' "$stage/SHA256SUMS")
    [ "${#hash}" -eq 64 ] || die "Missing or ambiguous SHA-256 for $name."
    case $hash in *[!a-fA-F0-9]*) die "Invalid SHA-256 for $name." ;; esac
    (cd "$stage" && printf '%s  %s\n' "$hash" "$name" | sha256sum --check --status) || die "SHA-256 mismatch for $name."
    if [ "$mode" = server ]; then
        tar -xzf "$stage/$name" -C "$stage" --strip-components=1 --no-same-owner inbox/usr/bin/inboxctl inbox/usr/share/crypt/web
    else
        tar -xzf "$stage/$name" -C "$stage" --strip-components=1 --no-same-owner \
            inbox/usr/bin/inbox inbox/usr/bin/inboxctl "inbox/$desktop" "inbox/$png" inbox/usr/share/crypt/web
    fi
    rm "$stage/$name" "$stage/SHA256SUMS"
fi

if [ "$mode" = server ]; then
    newctl=$stage/usr/bin/inboxctl
    tty=no
    if [ "$yes" = no ] && ( : </dev/tty ) 2>/dev/null; then tty=yes; fi
    ask() {
        printf '%s ' "$1" >/dev/tty
        IFS= read -r answer </dev/tty || die 'No answer; rerun with --yes to accept the defaults.'
    }
    # In a previous server install these lines record choices, never secrets.
    saved=no
    if [ -s "$app/server" ]; then
        saved=yes
        [ -n "$host" ] || host=$(sed -n '1p' "$app/server")
        [ -n "$files" ] || files=$(sed -n '2p' "$app/server")
    fi
    if [ -z "$host" ] && [ "$saved" = no ]; then
        host=$("$newctl" service tailnet-host)
        if [ "$tty" = yes ]; then
            ask "Name to reach Crypt at [${host:-only this machine for now}]:"
            host=${answer:-$host}
        fi
    fi
    if [ -n "$host" ]; then host=$("$newctl" service check-host "$host"); fi
    # Secret Service is on the user bus. On first boot that bus may not exist until lingering starts the manager.
    enable_boot
    backend=$("$newctl" credentials backend)
    if [ -d "$profile/credential-files" ]; then
        [ "$files" != no ] || die 'This profile already uses private password files; keeping its existing credentials.'
        files=yes
    fi
    if [ "$backend" = files ] && [ -z "$files" ]; then
        if [ "$tty" = yes ]; then
            ask 'No keyring. Keep mail passwords in files only this user can read? [Y/n]:'
            case $answer in ''|y|Y|yes|Yes) files=yes ;; n|N|no|No) files=no ;; *) die 'Use --file-credentials or --keyring-only.' ;; esac
        elif [ "$yes" = yes ]; then files=yes
        else die 'No keyring. Pass --file-credentials to keep mail passwords in private files, or --keyring-only.'
        fi
    fi
    files=${files:-no}
    printf '%s\n%s\n' "$host" "$files" > "$stage/server"
    program=$ctl
    args=serve
else
    "$stage/usr/bin/inbox" --version >/dev/null
    program=$gui
    args=--serve
fi

# Desktop files decode backslashes twice (string value, then quoted Exec argument).
desktop_exe=$(printf '%s' "$gui" | sed 's/\\/\\\\\\\\/g; s/["`$]/\\\\&/g; s/%/%%/g')
unit_exe=$(printf '%s' "$program" | sed 's/[\\"]/\\&/g; s/%/%%/g; s/\$/$$/g')
if [ "$mode" != server ]; then
    {
        printf '%s\n' "$mark"
        while IFS= read -r line; do
            case $line in Exec=*) printf 'Exec="%s" %%u\n' "$desktop_exe" ;; *) printf '%s\n' "$line" ;; esac
        done < "$stage/$desktop"
    } > "$stage/menu"
fi
if [ "$manager" = yes ]; then
    # A running user manager does not inherit this shell's XDG_DATA_HOME.
    unit_data=$(printf '%s' "$data" | sed 's/[\\"]/\\&/g; s/%/%%/g')
    restart=""
    if [ "$mode" = server ]; then restart="Restart=on-failure"; fi
    cat > "$stage/service" <<UNIT
$mark
[Unit]
Description=Crypt background service
[Service]
Environment="XDG_DATA_HOME=$unit_data"
ExecStart="$unit_exe" $args
$restart
[Install]
WantedBy=default.target
UNIT
else
    cat > "$stage/service" <<AUTOSTART
$mark
[Desktop Entry]
Type=Application
Name=Crypt background service
Exec="$desktop_exe" --serve
NoDisplay=true
Terminal=false
AUTOSTART
fi

mkdir -p "$bin"
if [ -n "$old" ]; then stop "$stage/usr/bin/inboxctl"; fi
ln -s "$release" "$stage/switch"
mv -Tf "$stage/switch" "$app"
link "$ctl" "$bin/inboxctl"
if [ "$mode" = server ]; then
    # A previous desktop or older server install may have owned these (checked above).
    rm -f "$bin/inbox" "$icon" "$menu"
else
    mkdir -p "$(dirname "$menu")" "$(dirname "$icon")"
    link "$gui" "$bin/inbox"
    link "$app/$png" "$icon"
    install -m 644 "$app/menu" "$menu"
    refresh_menu
fi
if [ "$manager" = yes ]; then
    mkdir -p "$(dirname "$unit")"
    install -m 644 "$app/service" "$unit"
    systemctl --user daemon-reload
    systemctl --user enable --now --quiet "$id.service"
    rm -f "$autostart"
    registration='systemd user unit'
else
    mkdir -p "$(dirname "$autostart")"
    install -m 644 "$app/service" "$autostart"
    rm -f "$unit" "$config/systemd/user/default.target.wants/$id.service"
    nohup setsid "$gui" --serve 9<&- </dev/null >/dev/null 2>&1 &
    registration='desktop autostart'
fi
if [ -n "$old" ]; then rm -rf -- "${root:?}/${old:?}"; fi
i=0
until "$ctl" --profile "$profile" service status 2>/dev/null | grep -q '^running pid='; do
    i=$((i + 1))
    [ "$i" -lt 50 ] || die "Crypt is installed, but its background service didn't answer. Its log is $profile/service.log"
    sleep 0.2
done
if [ "$mode" = server ]; then
    addr=$("$ctl" service status | sed -n 's/^running .* url=\([^ ]*\) .*/\1/p')
    [ -n "$addr" ] || die 'The server did not report a loopback address.'
    hint=" (use an SSH forward, or --host with an HTTPS proxy)"
    if [ -n "$host" ]; then
        "$ctl" service hosts add "$host" >/dev/null
        addr=https://$host; hint=
    fi
    store=
    if [ "$files" = yes ] && [ "$backend" = files ]; then
        "$ctl" credentials file >/dev/null
        store=' Mail passwords are kept in files only this user can read.'
    elif [ "$backend" = files ]; then store=' A keyring is required before adding mail passwords.'
    fi
    path=$("$ctl" pair --setup)
    printf 'Crypt is running.%s\nOpen %s%s\n' "$store" "$addr" "$hint"
    if [ -n "$path" ]; then printf 'Sign in once (5 minutes): %s%s\n' "$addr" "$path"; fi
    exit 0
fi
printf 'Crypt is installed in %s.\nIts background service is running and starts at login (%s).\n' "$app" "$registration"
if ! { ldconfig -p 2>/dev/null || :; } | grep -q 'libvulkan\.so\.1'; then
    printf '%s\n' 'To draw its window Crypt needs Vulkan: install libvulkan1 and mesa-vulkan-drivers (Fedora: vulkan-loader and mesa-vulkan-drivers).'
fi
