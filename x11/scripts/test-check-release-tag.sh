#!/bin/sh
# Test check-release-tag.sh against a throwaway remote.
set -eu
check=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/check-release-tag.sh
root=$(mktemp -d)
trap 'rm -rf "${root:?}"' EXIT
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@localhost GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@localhost

git init -q --bare "$root/remote"
git init -q -b main "$root/work"
cd "$root/work"
git remote add origin "$root/remote"
mkdir -p x11/src/agent
printf 'Package {\n    name: "agent"\n    version: "1.2.0"\n}\n' > x11/src/agent/package.blood
git add .
git commit -qm first
first=$(git rev-parse HEAD)
git commit -qm second --allow-empty
second=$(git rev-parse HEAD)
sed 's/1\.2\.0/1.3.0-rc.1/' x11/src/agent/package.blood > package
mv package x11/src/agent/package.blood
git commit -qam third
third=$(git rev-parse HEAD)
git checkout -q -b side "$second"
git commit -qm side --allow-empty
side=$(git rev-parse HEAD)
git tag x11-v1.2.0 "$first"
git tag -a -m annotated x11-v1.2.0-rc.1 "$second"
git tag x11-v1.2.0-side "$side"
git tag x11-v1.2.1 "$second"
git tag x11-v1.3.0-rc.1 "$third"
git tag x11-v1.3.0 "$third"
git tag x11-v1.2.00 "$second"
git push -q origin main --tags

accepts() {
    output=$(sh "$check" "$1" "$2") || { echo "rejected $1"; exit 1; }
    [ "$output" = "$3" ] || { echo "$1 printed '$output'"; exit 1; }
}
rejects() {
    if output=$(sh "$check" "$1" "$2" 2>&1); then echo "accepted $1"; exit 1; fi
    case "$output" in *"$3"*) ;; *) echo "$1 failed with: $output"; exit 1 ;; esac
}
accepts x11-v1.2.0 "$first" ''
accepts x11-v1.2.0-rc.1 "$second" --prerelease
accepts x11-v1.3.0-rc.1 "$third" --prerelease
rejects x11-v1.3.0 "$third" 'does not match agent version'
rejects x11-v1.2.0-side "$side" 'is not on main'
rejects x11-v1.2.1 "$second" 'does not match agent version'
rejects x11-v1.2.00 "$second" 'does not match agent version'
rejects x11-v1.2.0-absent "$second" 'no commit'
# The local tag still names the first commit.
git push -q -f origin "$second:refs/tags/x11-v1.2.0"
rejects x11-v1.2.0 "$first" 'not '"$first"
echo "release tag checks passed"
