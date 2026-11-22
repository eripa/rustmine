#!/bin/sh
# Flatten the superpowers submodule into .github/skills, the location the
# Copilot harness scans for project skills.
#
# Upstream keeps each skill one level down (skills/<name>/SKILL.md), but the
# scanner requires <skills-dir>/<name>/SKILL.md, so a submodule at .github/skills
# would land too deep. This copies the directories instead.
#
# .github/skills is generated and gitignored; re-run after bumping the submodule.
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
src="$repo_root/vendor/superpowers/skills"
dest="$repo_root/.github/skills"

if [ ! -d "$src" ]; then
  echo "sync-skills: $src missing - run 'git submodule update --init --depth 1'" >&2
  exit 1
fi

# Count first: an uninitialized or empty submodule must never wipe dest.
count=0
for d in "$src"/*/; do
  if [ -f "$d/SKILL.md" ]; then
    count=$((count + 1))
  fi
done
if [ "$count" -eq 0 ]; then
  echo "sync-skills: no skills with SKILL.md under $src" >&2
  exit 1
fi

rm -rf "$dest"
mkdir -p "$dest"
for d in "$src"/*/; do
  if [ ! -f "$d/SKILL.md" ]; then
    continue
  fi
  name=$(basename "$d")
  cp -R "$d" "$dest/$name"
done

echo "sync-skills: copied $count skills to ${dest#"$repo_root"/}"
