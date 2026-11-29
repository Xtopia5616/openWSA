# SPDX-License-Identifier: Apache-2.0
# Shared helpers for image/aosp17.sh and image/kernel.sh. Source this file; do not run it.

die() {
    printf 'Error: %s\n' "$*" >&2
    exit 1
}

require_linux_x86_64() {
    [[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || die 'Use an x86_64 Linux build machine.'
}

# Print the nearest existing directory at or above $1.
existing_parent() {
    local dir=$1
    while [[ ! -d $dir ]]; do
        dir=$(dirname -- "$dir")
    done
    printf '%s\n' "$dir"
}

require_native_filesystem() {
    local dir filesystem
    dir=$(existing_parent "$1")
    filesystem=$(findmnt -n -o FSTYPE -T "$dir")
    case $filesystem in
        9p|drvfs|virtiofs|ntfs|ntfs3|fuseblk|vfat|exfat)
            die "Use a native Linux filesystem such as ext4. Found $filesystem at $dir."
            ;;
    esac
}

require_tools() {
    local tool missing=()
    for tool in "$@"; do
        command -v "$tool" >/dev/null || missing+=("$tool")
    done
    [[ ${#missing[@]} == 0 ]] || die "Missing tools: ${missing[*]}"
}

print_host_resources() {
    printf 'Logical CPUs: %s\n' "$(getconf _NPROCESSORS_ONLN)"
    awk '/^MemTotal:/ { printf "RAM visible to Linux: %.1f GiB\n", $2 / 1048576 }' /proc/meminfo
    df -h -- "$(existing_parent "$1")"
}

# OPENWSA_AOSP_MIRROR redirects https://android.googlesource.com/ to a mirror with the
# same project layout, for example https://mirrors.tuna.tsinghua.edu.cn/git/AOSP/.
# The rewrite lives in this process's Git environment, so the checkout keeps the
# upstream URLs and the global Git configuration is unchanged. Needs Git 2.31 or later.
apply_aosp_mirror() {
    [[ -n ${OPENWSA_AOSP_MIRROR:-} ]] || return 0
    [[ $OPENWSA_AOSP_MIRROR == https://* ]] || die 'OPENWSA_AOSP_MIRROR must be an https:// URL.'
    local index=${GIT_CONFIG_COUNT:-0}
    export "GIT_CONFIG_KEY_$index=url.${OPENWSA_AOSP_MIRROR%/}/.insteadOf"
    export "GIT_CONFIG_VALUE_$index=https://android.googlesource.com/"
    export GIT_CONFIG_COUNT=$((index + 1))
    printf 'Fetching android.googlesource.com projects from %s\n' "$OPENWSA_AOSP_MIRROR"
}

# Fail unless every Repo project is checked out at its manifest revision without local changes.
require_clean_checkout() {
    repo forall -e -c '
        expected=$(git rev-parse --verify "$REPO_LREV^{commit}") &&
            current=$(git rev-parse --verify HEAD) &&
            changes=$(git status --porcelain) || exit 1
        if [ "$current" != "$expected" ] || [ -n "$changes" ]; then
            printf "Expected a clean checkout of the manifest revision in %s\n" "$REPO_PATH" >&2
            exit 1
        fi
    '
}
