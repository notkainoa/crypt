#!/bin/bash
# Build, verify and package the unsigned Linux deliverables. Never starts
# the desktop app.
set -euo pipefail
export LC_ALL=C

die() { printf '%s\n' "$*" >&2; exit 1; }
usage='usage: scripts/bundle-linux.sh [--allow-dirty] [--skip-build]'
allow_dirty=no
skip_build=no
for arg in "$@"; do
    case "$arg" in
        --help|-h) echo "$usage"; exit 0 ;;
        --allow-dirty) allow_dirty=yes ;;
        --skip-build) skip_build=yes ;;
        *) die "$usage" ;;
    esac
done
[ "$(uname -s)" = Linux ] || die 'Linux is required'
cd "$(dirname "$0")/.."
root=$PWD
revision() {
    local head status
    # A synced source folder has no Git history: the build is `unknown`, number 1.
    if [ ! -e "$root/.git" ]; then printf 'unknown\n'; return 0; fi
    head=$(git rev-parse --verify HEAD) || return 1
    status=$(git status --porcelain=v1 --untracked-files=all) || return 1
    if [ -n "$status" ]; then
        [ "$allow_dirty" = yes ] || { echo 'Dirty worktree; commit changes or pass --allow-dirty.' >&2; return 1; }
        head=$head-dirty
    fi
    printf '%s\n' "$head"
}
stamp=$(revision)
if [ "$stamp" = unknown ]; then
    build_number=1
else
    # The commits in the history being bundled, so it only goes up along main.
    build_number=$(git rev-list --count "${stamp%-dirty}")
fi
echo "Build revision: $stamp, build number: $build_number"

needs=(strings cc mksquashfs unsquashfs dpkg-deb sha256sum)
[ "$skip_build" = yes ] || needs+=(cargo)
for tool in "${needs[@]}"; do
    command -v "$tool" >/dev/null 2>&1 || die "Missing $tool; install it and try again"
done
target=${CARGO_TARGET_DIR:-"$root/target"}
case $target in /*) ;; *) target="$root/$target" ;; esac
mkdir -p "$target"
stage=$(mktemp -d "$target/inbox-pack.XXXXXX")
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM

gui="$target/release/inbox"
cli="$target/release/inboxctl"
if [ "$skip_build" = no ]; then
    export CRYPT_RELEASE_COMMIT=${CRYPT_RELEASE_COMMIT:-$stamp} CRYPT_BUILD_NUMBER=${CRYPT_BUILD_NUMBER:-$build_number}
    cargo build --locked --release -p inbox-desktop -p inboxctl --no-default-features
fi
for bin in "$gui" "$cli"; do [ -x "$bin" ] || die "Missing executable: $bin"; done
[ "$(revision)" = "$stamp" ] || die 'Worktree changed during the build; retry'

# Names compiled only into debug builds and only with the test mode: none may be in a shipped
# binary. Kept equal to scripts/release-check.sh.
debug_only="INBOX_TEST_KEYCHAIN INBOX_TEST_KEYCHAIN_LOG INBOX_TEST_CREDENTIAL_LOG INBOX_TEST_PICTURE_HOST INBOX_KEYS_RUNE INBOX_KEYS_TRACE INBOX_TEST_ALERT_PNG INBOX_TEST_ALERT_ANSWERS INBOX_TEST_UNREPAIRABLE INBOX_TEST_CANNOT INBOX_TEST_CHECKING_HEADLESS INBOX_TEST_QUICKLOOK INBOX_TEST_ATTACH INBOX_TEST_WAKE INBOX_TEST_PANIC INBOX_TEST_FRONT INBOX_TEST_SAVE_TO INBOX_TEST_PRINT INBOX_TEST_LOGIN INBOX_TEST_REPAIR_PAUSE_MS"
lab_only="INBOX_FIXTURE_CA INBOX_FIXTURE_NETWORK INBOX_FIXTURE_BROWSER INBOX_FIXTURE_CAP INBOX_GOOGLE_API_BASE INBOX_GOOGLE_OAUTH_CONFIG INBOX_MS_AUTHORITY INBOX_MS_IMAP INBOX_MS_SMTP INBOX_POLL_SECS INBOX_DEMO INBOX_NOW INBOX_HOUR12 INBOX_REGION INBOX_CLOCK_FILE INBOX_TEST_DISCOVERY INBOX_TEST_KEYCHAIN_ASK INBOX_TEST_KEYCHAIN_FAIL INBOX_TEST_NATIVE_PATH INBOX_TEST_NO_BATCH INBOX_TEST_TIMING INBOX_TEST_BATCH_WAITED INBOX_TEST_NO_MOVEDKIM INBOX_TEST_QUOTA_SCALE INBOX_TEST_SCRUB_NOW INBOX_TEST_SEND_GATE INBOX_TEST_LINGER_MS"
for bin in "$gui" "$cli"; do
    found=$(strings -a "$bin" | grep 'INBOX_' || true)
    # Literals run together in a binary ("INBOX_TEST_PICTURE_HOSTINBOX_METRICS"): a name counts
    # when what follows it can't continue it (INBOX_TEST_KEYCHAIN_ASK is another, allowed name).
    for name in $debug_only $lab_only; do
        if grep -Eq "$name(INBOX_|RUNE_|[^A-Z0-9_]|$)" <<< "$found"; then
            die "$(basename "$bin"): $name is in a release binary"
        fi
    done
done
echo "strings: no debug-only or test-mode name in inbox or inboxctl"

tmp=$(mktemp -d "$stage/check.XXXXXX")
rc=0
out=$(env -i HOME="$tmp" PATH=/usr/bin:/bin "$gui" --version 2>&1) || rc=$?
[ "$rc" = 0 ] || die "inbox --version failed (exit $rc): $out"
# Use the binary's complete release stamp, including when packaging a prebuilt binary.
# +dev sorts above the legacy 0.0.0 package (unlike ~dev), and below stable 0.1.0.
line=${out%%$'\n'*}
stamp_re='^Crypt ([0-9]+\.[0-9]+\.[0-9]+)(-dev-([1-9][0-9]*))? \(([0-9]+)\)'
[[ $line =~ $stamp_re ]] || die "Invalid Crypt version: $line"
version=${BASH_REMATCH[1]}
if [[ -n ${BASH_REMATCH[2]} ]]; then
    [[ ${BASH_REMATCH[3]} = "${BASH_REMATCH[4]}" ]] || die "Mismatched dev build: $line"
    version+=+dev${BASH_REMATCH[3]}
fi
grep -q '^test mode: no' <<< "$out" || die "inbox --version does not say it has no test mode: $out"
grep -q 'real profile: may open it' <<< "$out" || die "inbox --version does not say it may open the real profile: $out"
rm -rf "$tmp"
echo "inbox --version: $version, no test mode, may open the real profile"

# The test mode's switches, each refused before any window, store or keychain call, and nothing
# made in the throwaway HOME.
tmp=$(mktemp -d "$stage/check.XXXXXX")
for how in "INBOX_PROFILE=$tmp/p" "RUNE_DIRS_ROOT=$tmp/r" "--snap $tmp/s.png" "--html-batch $tmp/h"; do
    rc=0
    case $how in
        -*) out=$(env -i HOME="$tmp" PATH=/usr/bin:/bin "$gui" $how 2>&1) || rc=$? ;;
        *) out=$(env -i HOME="$tmp" PATH=/usr/bin:/bin "$how" "$gui" 2>&1) || rc=$? ;;
    esac
    if [ "$rc" = 0 ] || [ -n "$(ls -A "$tmp")" ]; then
        made=$(ls -A "$tmp" | tr '\n' ' ')
        rm -rf "$tmp"
        die "inbox did not refuse ${how%% *} (exit $rc, made: $made)"
    fi
done
"$cli" --help > /dev/null || die 'inboxctl --help failed'
rc=0
out=$("$cli" --profile "$tmp/p" --fixture directory 2>&1) || rc=$?
if [ "$rc" = 0 ] || ! grep -q 'no test mode' <<< "$out" || [ -e "$tmp/p" ]; then
    rm -rf "$tmp"
    die "inboxctl did not refuse --fixture (exit $rc: $out)"
fi
rm -rf "$tmp"
echo 'The test mode is refused: INBOX_PROFILE, RUNE_DIRS_ROOT, --snap, --html-batch and inboxctl --fixture; inboxctl --help exits 0'

ldd_summary() {
    local bin=$1 out outside
    if ! out=$(ldd "$bin" 2>/dev/null); then
        printf '  %s: not a dynamic executable\n' "$(basename "$bin")"
        return 0
    fi
    outside=$(awk '/=>/ && $3 !~ /^\/(lib|usr\/lib)/ { print "    " $1 " => " $3 }' <<< "$out")
    printf '  %s: %s shared libraries' "$(basename "$bin")" "$(awk '/=>/ { n++ } END { print n + 0 }' <<< "$out")"
    if [ -z "$outside" ]; then
        echo
    else
        printf ', outside /lib and /usr/lib:\n%s\n' "$outside"
    fi
}
echo 'Binaries:'
stat -c '  %n: %s bytes' "$gui" "$cli"
echo 'Shared libraries:'
ldd_summary "$gui"
ldd_summary "$cli"

# A release may supply the matching, architecture-independent web build from its build job.
web=${CRYPT_WEB_DIR:-$target/web}
if [ -z "${CRYPT_WEB_DIR:-}" ] && [ "$skip_build" = no ]; then
    rustup target add wasm32-unknown-unknown
    version_bindgen=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/"/, "", $3); print $3 }' Cargo.lock)
    if [ "$(wasm-bindgen --version 2>/dev/null || :)" != "wasm-bindgen $version_bindgen" ]; then
        cargo install --locked --version "$version_bindgen" --root "$target/web-tools" wasm-bindgen-cli
        export PATH="$target/web-tools/bin:$PATH"
    fi
    CARGO_TARGET_DIR="$target" sh scripts/web-build.sh --package
fi
for file in index.html app.js app_bg.wasm fonts/InterVariable.ttf fonts/IBMPlexMono-Regular.ttf; do
    [ -s "$web/$file" ] || die "Missing web asset $web/$file; run scripts/web-build.sh first"
done

for icon in 192 512; do
    [ -f "$root/apps/desktop/assets/Inbox-$icon.png" ] || die "Missing icon: apps/desktop/assets/Inbox-$icon.png"
done
desktop="$stage/me.kainoa.aplos.desktop"
cat > "$desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Crypt
Exec=inbox %u
Icon=me.kainoa.aplos
Categories=Network;Email;
MimeType=x-scheme-handler/mailto;x-scheme-handler/inbox;
StartupWMClass=me.kainoa.aplos
StartupNotify=true
EOF
desktop_deb="$stage/me.kainoa.aplos.deb.desktop"
sed 's|^Exec=inbox |Exec=/usr/bin/inbox |' "$desktop" > "$desktop_deb"
if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$desktop_deb" "$desktop"
    echo 'Desktop entries: desktop-file-validate passed'
else
    echo 'Desktop entries: desktop-file-validate is not installed, so not checked'
fi

mkdir -p "$target/dist"
case $(uname -m) in
    x86_64|amd64) deb_arch=amd64 ;;
    aarch64|arm64) deb_arch=arm64 ;;
    *) die "No Debian architecture for $(uname -m)" ;;
esac
deb="$target/dist/inbox_${version}_${deb_arch}.deb"
pkg="$stage/deb"
install -d -m 755 "$pkg/DEBIAN" "$pkg/usr/bin" "$pkg/usr/share/applications" \
    "$pkg/usr/share/icons/hicolor/512x512/apps" "$pkg/usr/share/icons/hicolor/192x192/apps"
install -m 755 "$gui" "$pkg/usr/bin/inbox"
install -m 755 "$cli" "$pkg/usr/bin/inboxctl"
install -m 644 "$root/apps/desktop/assets/Inbox-512.png" "$pkg/usr/share/icons/hicolor/512x512/apps/me.kainoa.aplos.png"
install -m 644 "$root/apps/desktop/assets/Inbox-192.png" "$pkg/usr/share/icons/hicolor/192x192/apps/me.kainoa.aplos.png"
install -m 644 "$desktop_deb" "$pkg/usr/share/applications/me.kainoa.aplos.desktop"
mkdir -p "$pkg/usr/share/crypt"
cp -R "$web" "$pkg/usr/share/crypt/web"
cat > "$pkg/DEBIAN/control" <<EOF
Package: inbox
Version: $version
Section: mail
Priority: optional
Architecture: $deb_arch
Maintainer: Crypt <inbox@anoma.ly>
Depends: libc6, libfontconfig1, libvulkan1 | libgl1, libxkbcommon0, xdg-utils
Description: Crypt desktop email client
EOF
cat > "$pkg/DEBIAN/postinst" <<'EOF'
#!/bin/sh
# Best effort: the database is a cache, and desktop-file-utils may not be installed.
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
EOF
cat > "$pkg/DEBIAN/postrm" <<'EOF'
#!/bin/sh
# Best effort, as on install. Nothing here touches ~/.local/share/me.kainoa.aplos: that folder is
# the person's mail, and removing this package never deletes it.
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
EOF
chmod 0755 "$pkg/DEBIAN/postinst" "$pkg/DEBIAN/postrm"
rm -f "$deb"
dpkg-deb --root-owner-group --build "$pkg" "$deb"

appdir="$stage/Inbox.AppDir"
install -d -m 755 "$appdir/usr/bin" "$appdir/usr/share/applications" "$appdir/usr/share/icons/hicolor/512x512/apps"
install -m 755 "$gui" "$appdir/usr/bin/inbox"
install -m 755 "$cli" "$appdir/usr/bin/inboxctl"
install -m 644 "$root/apps/desktop/assets/Inbox-512.png" "$appdir/me.kainoa.aplos.png"
ln -s me.kainoa.aplos.png "$appdir/.DirIcon"
install -m 644 "$root/apps/desktop/assets/Inbox-512.png" "$appdir/usr/share/icons/hicolor/512x512/apps/me.kainoa.aplos.png"
install -m 644 "$desktop" "$appdir/me.kainoa.aplos.desktop"
install -m 644 "$desktop" "$appdir/usr/share/applications/me.kainoa.aplos.desktop"
mkdir -p "$appdir/usr/share/crypt"
cp -al "$pkg/usr/share/crypt/web" "$appdir/usr/share/crypt/web"
cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
if [ -z "${APPDIR:-}" ]; then
    APPDIR=$(dirname "$(readlink -f "$0")")
    export APPDIR
fi
exec "$APPDIR/usr/bin/inbox" "$@"
EOF
chmod 0755 "$appdir/AppRun"
mksquashfs "$appdir" "$stage/payload.sqfs" -root-owned -noappend -comp gzip

# The launcher in front of the image. The AppImage is this program, the squashfs payload, then a
# 16-byte trailer: the payload's offset in this file (8 bytes, little-endian) and "INBOXAI1".
# Unpacking uses unsquashfs, not a FUSE mount, so the AppImage runs in a container too.
cat > "$stage/inbox-appimage.c" <<'LAUNCHER'
// The launcher in front of an Inbox AppImage. It is followed by a squashfs image and a 16-byte
// trailer: the image's offset in this file (8 bytes, little-endian) and "INBOXAI1". An AppImage
// normally mounts its image with FUSE; this one unpacks with unsquashfs instead, so it runs the
// same way on a desktop and in a container with no FUSE. `--appimage-extract` unpacks into
// ./squashfs-root, as other AppImages do; a plain run unpacks once into a private folder under
// $TMPDIR and starts AppRun from there.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <ftw.h>
#include <inttypes.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

/// The trailer's last 8 bytes.
static const char magic[] = "INBOXAI1";

static int complain(const char *what) {
    fprintf(stderr, "inbox: %s: %s\n", what, strerror(errno));
    return 1;
}

/// Where the squashfs image starts: the trailer's offset, checked against the image's own magic.
static int payload_offset(const char *self, uint64_t *offset) {
    unsigned char trailer[16];
    unsigned char image[4];
    struct stat st;
    int fd = open(self, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return complain(self);
    if (fstat(fd, &st) < 0) { int e = errno; close(fd); errno = e; return complain(self); }
    if (st.st_size < (off_t)sizeof trailer || pread(fd, trailer, sizeof trailer, st.st_size - (off_t)sizeof trailer) != (ssize_t)sizeof trailer) {
        close(fd);
        fprintf(stderr, "inbox: %s is not a Crypt AppImage\n", self);
        return 1;
    }
    if (memcmp(trailer + 8, magic, 8) != 0) {
        close(fd);
        fprintf(stderr, "inbox: %s is not a Crypt AppImage\n", self);
        return 1;
    }
    *offset = 0;
    for (int i = 7; i >= 0; i--) *offset = (*offset << 8) | trailer[i];
    if (pread(fd, image, 4, (off_t)*offset) != 4 || memcmp(image, "hsqs", 4) != 0) {
        close(fd);
        fprintf(stderr, "inbox: %s is damaged: there is no squashfs image at its trailer's offset\n", self);
        return 1;
    }
    close(fd);
    return 0;
}

static int remove_entry(const char *path, const struct stat *st, int type, struct FTW *walk) {
    (void)st; (void)type; (void)walk;
    return remove(path);
}

/// Removes a folder this program made, and everything under it.
static void remove_tree(const char *path) {
    nftw(path, remove_entry, 16, FTW_DEPTH | FTW_PHYS);
}

/// unsquashfs reads the image at the trailer's offset in this file (squashfs-tools 4.5 and later).
static int unpack(const char *self, uint64_t offset, const char *dest) {
    char at[32];
    snprintf(at, sizeof at, "%" PRIu64, offset);
    pid_t pid = fork();
    if (pid < 0) return complain("cannot start unsquashfs");
    if (pid == 0) {
        execlp("unsquashfs", "unsquashfs", "-q", "-n", "-o", at, "-d", dest, self, (char *)NULL);
        fprintf(stderr, "inbox: cannot run unsquashfs (is squashfs-tools installed?): %s\n", strerror(errno));
        _exit(127);
    }
    int status;
    if (waitpid(pid, &status, 0) < 0) return complain("cannot wait for unsquashfs");
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
        fprintf(stderr, "inbox: unsquashfs could not unpack %s\n", self);
        return 1;
    }
    return 0;
}

/// A folder this program made: ours, not a symlink, and private (0700).
static int usable(const char *dir) {
    struct stat st;
    return lstat(dir, &st) == 0 && S_ISDIR(st.st_mode) && st.st_uid == getuid() && (st.st_mode & 077) == 0;
}

/// Unpacks beside `dir`, then renames the finished folder into place: another launch finds either
/// no folder or a complete one, never a half-written AppDir.
static int populate(const char *self, uint64_t offset, const char *dir) {
    char temp[PATH_MAX];
    int n = snprintf(temp, sizeof temp, "%s.XXXXXX", dir);
    if (n < 0 || (size_t)n >= sizeof temp) {
        fprintf(stderr, "inbox: temporary folder name is too long\n");
        return 1;
    }
    if (!mkdtemp(temp)) return complain("cannot make a folder in TMPDIR");
    if (unpack(self, offset, temp)) {
        remove_tree(temp);
        return 1;
    }
    chmod(temp, 0700);
    if (rename(temp, dir) != 0) {
        int e = errno;
        remove_tree(temp);
        if ((e != EEXIST && e != ENOTEMPTY) || !usable(dir)) {
            errno = e;
            return complain(dir);
        }
    }
    return 0;
}

/// The folder a build's extraction lives in: its own when $TMPDIR is private, with the account's
/// number when it is the shared /tmp.
static int appdir(char *out, size_t cap, const char *self, uint64_t offset) {
    struct stat st;
    char key[64];
    if (stat(self, &st) < 0) return complain(self);
    snprintf(key, sizeof key, ":%ju:%jd:%ld:%" PRIu64, (uintmax_t)st.st_size, (intmax_t)st.st_mtime, (long)st.st_mtim.tv_nsec, offset);
    uint64_t hash = 14695981039346656037ULL;
    for (const char *s = self; *s; s++) hash = (hash ^ (unsigned char)*s) * 1099511628211ULL;
    for (const char *s = key; *s; s++) hash = (hash ^ (unsigned char)*s) * 1099511628211ULL;
    const char *tmp = getenv("TMPDIR");
    int private = tmp != NULL && *tmp != '\0';
    if (!private) tmp = "/tmp";
    int n = private
        ? snprintf(out, cap, "%s/inbox-appimage-%016" PRIx64, tmp, hash)
        : snprintf(out, cap, "%s/inbox-appimage-%lu-%016" PRIx64, tmp, (unsigned long)getuid(), hash);
    if (n < 0 || (size_t)n >= cap) {
        fprintf(stderr, "inbox: temporary folder name is too long\n");
        return 1;
    }
    return 0;
}

static int apprun(char *out, size_t cap, const char *dir) {
    int n = snprintf(out, cap, "%s/AppRun", dir);
    if (n < 0 || (size_t)n >= cap) {
        fprintf(stderr, "inbox: AppDir path is too long\n");
        return 1;
    }
    return 0;
}

/// Starts AppRun in `dir` with APPIMAGE and APPDIR set, as the AppImage runtime does.
static int exec_appdir(const char *dir, const char *self, char **argv) {
    char run[PATH_MAX];
    if (apprun(run, sizeof run, dir)) return 1;
    setenv("APPIMAGE", self, 1);
    setenv("APPDIR", dir, 1);
    argv[0] = run;
    execv(run, argv);
    return complain(run);
}

static int run_cached(const char *self, uint64_t offset, char **argv) {
    char dir[PATH_MAX];
    char run[PATH_MAX];
    if (appdir(dir, sizeof dir, self, offset) || apprun(run, sizeof run, dir)) return 1;
    if (usable(dir)) {
        if (access(run, X_OK) == 0) return exec_appdir(dir, self, argv);
        remove_tree(dir); // a half-finished extraction of ours
    } else {
        struct stat st;
        if (lstat(dir, &st) == 0) {
            fprintf(stderr, "inbox: %s exists and is not an extraction Crypt made; remove it\n", dir);
            return 1;
        }
    }
    if (populate(self, offset, dir)) return 1;
    return exec_appdir(dir, self, argv);
}

/// --appimage-extract-and-run: unpack into a fresh folder, start AppRun and remove the folder
/// when the app exits.
static int run_once(const char *self, uint64_t offset, char **argv) {
    const char *tmp = getenv("TMPDIR");
    char dir[PATH_MAX];
    if (tmp == NULL || *tmp == '\0') tmp = "/tmp";
    int n = snprintf(dir, sizeof dir, "%s/inbox-appimage-XXXXXX", tmp);
    if (n < 0 || (size_t)n >= sizeof dir) {
        fprintf(stderr, "inbox: temporary folder name is too long\n");
        return 1;
    }
    if (!mkdtemp(dir)) return complain("cannot make a folder in TMPDIR");
    chmod(dir, 0700);
    if (unpack(self, offset, dir)) {
        remove_tree(dir);
        return 1;
    }
    pid_t pid = fork();
    if (pid < 0) {
        remove_tree(dir);
        return complain("cannot start Crypt");
    }
    if (pid == 0) {
        exec_appdir(dir, self, argv + 1);
        _exit(127);
    }
    int status;
    if (waitpid(pid, &status, 0) < 0) {
        remove_tree(dir);
        return complain("cannot wait for Crypt");
    }
    remove_tree(dir);
    return WIFEXITED(status) ? WEXITSTATUS(status) : 1;
}

static int extract_here(const char *self, uint64_t offset) {
    struct stat st;
    if (lstat("squashfs-root", &st) == 0) {
        fprintf(stderr, "inbox: ./squashfs-root already exists; remove it and run again\n");
        return 1;
    }
    return unpack(self, offset, "squashfs-root");
}

int main(int argc, char **argv) {
    char self[PATH_MAX];
    ssize_t n = readlink("/proc/self/exe", self, sizeof self - 1);
    if (n < 0) return complain("cannot find this AppImage");
    self[n] = '\0';
    uint64_t offset = 0;
    if (payload_offset(self, &offset)) return 1;
    if (argc > 1 && strcmp(argv[1], "--appimage-extract") == 0) {
        if (argc > 2) {
            fprintf(stderr, "inbox: --appimage-extract takes no arguments\n");
            return 1;
        }
        return extract_here(self, offset);
    }
    if (argc > 1 && strcmp(argv[1], "--appimage-extract-and-run") == 0) return run_once(self, offset, argv);
    return run_cached(self, offset, argv);
}
LAUNCHER
cc -O2 -s "$stage/inbox-appimage.c" -o "$stage/inbox-appimage"
printf 'AppImage launcher: %s bytes\n' "$(stat -c %s "$stage/inbox-appimage")"

# The trailer's 8 offset bytes are little-endian, as the launcher reads them.
u64_le() {
    local n=$1 byte
    for _ in 1 2 3 4 5 6 7 8; do
        byte=$((n & 255))
        printf "\\$(printf '%03o' "$byte")"
        n=$((n >> 8))
    done
}
offset=$(stat -c %s "$stage/inbox-appimage")
arch=$(uname -m)
appimage="$target/dist/Inbox-${version}-${arch}.AppImage"
rm -f "$appimage"
{
    cat "$stage/inbox-appimage" "$stage/payload.sqfs"
    u64_le "$offset"
    printf 'INBOXAI1'
} > "$appimage"
chmod 0755 "$appimage"

# The launcher reads its own trailer: prove it on the package that will ship, without starting
# the app.
mkdir "$stage/extract"
(cd "$stage/extract" && "$appimage" --appimage-extract > /dev/null) || die 'The AppImage launcher could not extract its own payload'
cmp -s "$gui" "$stage/extract/squashfs-root/usr/bin/inbox" || die 'The AppImage does not carry the verified inbox binary'
[ -x "$stage/extract/squashfs-root/AppRun" ] || die 'The AppImage has no executable AppRun'

printf 'Deb: %s (%s bytes)\n' "$deb" "$(stat -c %s "$deb")"
printf 'AppImage: %s (%s bytes)\n' "$appimage" "$(stat -c %s "$appimage")"
sha256sum "$deb" "$appimage"

archive="$target/dist/Inbox-${version}-${arch}.tar.gz"
tar -czf "$archive" -C "$appdir" --transform='s,^,inbox/,' \
    usr/bin/{inbox,inboxctl} usr/share/applications/me.kainoa.aplos.desktop \
    usr/share/icons/hicolor/512x512/apps/me.kainoa.aplos.png usr/share/crypt/web
sha256sum "$archive"

if command -v rpmbuild >/dev/null; then
    cat > "$stage/inbox.spec" <<'EOF'
%global debug_package %{nil}
%global __os_install_post %{nil}
%global _build_id_links none
Name: inbox
Version: %{inbox_version}
Release: 1
Summary: Crypt desktop email client
License: MIT
Requires: glibc, fontconfig, (vulkan-loader or libglvnd-glx), libxkbcommon, xdg-utils
%description
Crypt desktop email client.
%install
mkdir -p "%{buildroot}"
cp -a "%{inbox_pkg}/usr" "%{buildroot}/"
%files
/usr/bin/inbox
/usr/bin/inboxctl
/usr/share/applications/me.kainoa.aplos.desktop
/usr/share/icons/hicolor/*/apps/me.kainoa.aplos.png
/usr/share/crypt
EOF
    rpmbuild -bb --define "_topdir $stage/rpmbuild" --define "_rpmdir $target/dist" \
        --define '_rpmfilename %{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}.rpm' \
        --define "inbox_version $version" --define "inbox_pkg $pkg" "$stage/inbox.spec"
    sha256sum "$target/dist/inbox-$version-1.$arch.rpm"
fi
