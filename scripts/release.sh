#!/bin/sh
# Release by hand (no CI): checks, image build, image archive, tag, push, GitHub release.
#
#   scripts/release.sh 0.1.0                 build + archive + tag locally, print what is left
#   PUSH=1 scripts/release.sh 0.1.0          also: docker push to ghcr.io, git push of main + tag, GitHub release (needs `gh`)
#   DRY_RUN=1 scripts/release.sh 0.1.0       only show the commands
#
# Needs: docker, git; for PUSH=1 `docker login ghcr.io -u bebug` (token with write:packages) and `gh auth login`.
set -eu

V="${1:?usage: scripts/release.sh <version, e.g. 0.1.0>}"
IMG="${IMAGE:-ghcr.io/bebug/xdcc-hub}"
cd "$(dirname "$0")/.."

say() { printf '== %s\n' "$*"; }
die() { printf 'ERROR: %s\n' "$*" >&2; exit 1; }
run() {
    if [ "${DRY_RUN:-}" = 1 ]; then printf '+ %s\n' "$*"; else "$@"; fi
}

# ---- checks ---------------------------------------------------------------------------------
case "$V" in [0-9]*.[0-9]*.[0-9]*) ;; *) die "version must look like 1.2.3 (got '$V')" ;; esac
[ "$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)" = "$V" ] \
    || die "Cargo.toml says version $(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1), not $V (bump it, commit, run again)"
[ "$(git rev-parse --abbrev-ref HEAD)" = main ] || die "not on main"
[ -z "$(git status --porcelain)" ] || die "uncommitted changes"
git fetch -q origin main 2>/dev/null || say "(could not reach origin: skipping the up-to-date check)"
if git rev-parse -q --verify origin/main >/dev/null; then
    [ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || die "main differs from origin/main (push or pull first)"
fi
git rev-parse -q --verify "refs/tags/v$V" >/dev/null && die "tag v$V exists already"
if [ "${SKIP_TESTS:-}" != 1 ]; then
    say "tests"
    run cargo test --locked
    run sh docker/test-entrypoint.sh
fi

# ---- image ----------------------------------------------------------------------------------
say "docker build"
# one local build for the archive and a quick check (host architecture); the registry gets amd64 + arm64 in PUSH mode
run docker build --build-arg "VERSION=$V" -t "$IMG:$V" -t "$IMG:latest" -t xdcc-hub:local .
mkdir -p dist
say "image archive (for people without a registry: docker load < file)"
if [ "${DRY_RUN:-}" = 1 ]; then
    echo "+ docker save $IMG:$V | gzip > dist/xdcc-hub-$V-image.tar.gz"
else
    docker save "$IMG:$V" | gzip > "dist/xdcc-hub-$V-image.tar.gz"
    (cd dist && sha256sum "xdcc-hub-$V-image.tar.gz" > "xdcc-hub-$V-image.tar.gz.sha256")
fi

say "Windows zip"
run scripts/build-windows.sh

# ---- tag ------------------------------------------------------------------------------------
say "tag v$V"
run git tag -a "v$V" -m "xdcc-hub $V"

if [ "${PUSH:-}" != 1 ]; then
    cat <<EOF

Built and tagged locally. To publish:
  docker login ghcr.io -u bebug                 # token with write:packages, once
  docker buildx create --name multi --driver docker-container     # once
  docker buildx build --builder multi --platform linux/amd64,linux/arm64 --build-arg VERSION=$V -t $IMG:$V -t $IMG:latest --push .
  git push origin main "v$V"
  gh release create "v$V" --title "xdcc-hub $V" --notes-file RELEASE_NOTES.md dist/xdcc-hub-$V-image.tar.gz* dist/xdcc-hub-$V-windows-x64.zip
(or: PUSH=1 scripts/release.sh $V does it, after you removed the tag with: git tag -d v$V)
Then, once, on github.com -> your profile -> Packages -> xdcc-hub -> Package settings: visibility "Public".
EOF
    exit 0
fi

# ---- publish --------------------------------------------------------------------------------
say "push image"
# multi-arch (amd64 + arm64, cross-compiled, no emulator): needs a docker-container builder, created once
docker buildx inspect multi >/dev/null 2>&1 || run docker buildx create --name multi --driver docker-container
run docker buildx build --builder multi --platform linux/amd64,linux/arm64 --build-arg "VERSION=$V" -t "$IMG:$V" -t "$IMG:latest" --push .
say "push git"
run git push origin main "v$V"
say "GitHub release"
if command -v gh >/dev/null 2>&1; then
    run gh release create "v$V" --title "xdcc-hub $V" --notes-file RELEASE_NOTES.md "dist/xdcc-hub-$V-image.tar.gz" "dist/xdcc-hub-$V-image.tar.gz.sha256" "dist/xdcc-hub-$V-windows-x64.zip"
else
    echo "gh is not installed: create the release on https://github.com/bebug/xdcc-hub/releases/new?tag=v$V"
    echo "(notes: RELEASE_NOTES.md, attach dist/xdcc-hub-$V-image.tar.gz, .sha256 and the Windows zip)"
fi
