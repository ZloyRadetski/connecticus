#!/usr/bin/env bash
# Usage: ./release.sh 0.3.0 — sets the version, commits, tags and pushes.
# GitHub Actions then builds the release, and every installed app offers the update.
set -euo pipefail
cd "$(dirname "$0")"
version=${1:-}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Укажите версию, например: ./release.sh 0.3.0" >&2; exit 1; }
[ "$(git branch --show-current)" = main ] || { echo "Выпускать нужно из ветки main" >&2; exit 1; }
[ -z "$(git status --porcelain)" ] || { echo "Сначала сохраните изменения в git" >&2; exit 1; }
sed -i "s/^version = .*/version = \"$version\"/" Cargo.toml
sed -i "/^name = \"connecticus\"$/{n;s/.*/version = \"$version\"/}" Cargo.lock
git diff --quiet || git commit -qam "Release $version"
git tag "v$version"
git push -q --atomic origin main "v$version"
echo "Сборка: $(sed -n 's/^repository = "\(.*\)"/\1/p' Cargo.toml)/actions"
