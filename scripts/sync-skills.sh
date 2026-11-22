#!/bin/sh
# Flatten the vendored skills into .github/skills, the location the Copilot
# harness scans for project skills.
#
# Two upstream shapes, one destination layout:
#
#   vendor/superpowers/skills/<name>/SKILL.md   ->  .github/skills/<name>/SKILL.md
#   vendor/unslop/SKILL.md (skill at repo root) ->  .github/skills/unslop/
#
# Superpowers keeps each skill one level down, so a submodule at .github/skills
# would land too deep for the scanner; the directories are copied instead.
# Unslop is a single skill whose SKILL.md sits at its repo root, so the checkout
# is copied whole (minus top-level dot-entries, which are git metadata and CI
# config, not part of the skill).
#
# .github/skills is generated and gitignored; re-run after bumping a submodule.
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
superpowers_src="$repo_root/vendor/superpowers/skills"
unslop_src="$repo_root/vendor/unslop"
dest="$repo_root/.github/skills"

if [ ! -d "$superpowers_src" ]; then
  echo "sync-skills: $superpowers_src missing - run 'just init'" >&2
  exit 1
fi
if [ ! -f "$unslop_src/SKILL.md" ]; then
  echo "sync-skills: $unslop_src/SKILL.md missing - run 'just init'" >&2
  exit 1
fi

# Count first: an uninitialized or empty submodule must never wipe dest.
count=0
for d in "$superpowers_src"/*/; do
  if [ -f "$d/SKILL.md" ]; then
    count=$((count + 1))
  fi
done
if [ "$count" -eq 0 ]; then
  echo "sync-skills: no skills with SKILL.md under $superpowers_src" >&2
  exit 1
fi

# Build the tree beside dest, then swap it in, so a failure part-way through
# leaves the previously synced skills in place.
mkdir -p "$repo_root/.github"
stage=$(mktemp -d "$repo_root/.github/.skills.XXXXXX")
trap 'rm -rf "$stage"' EXIT HUP INT TERM

for d in "$superpowers_src"/*/; do
  if [ ! -f "$d/SKILL.md" ]; then
    continue
  fi
  name=$(basename "$d")
  cp -R "$d" "$stage/$name"
done

mkdir -p "$stage/unslop"
# The glob skips dot-entries: .git, .github and .gitignore are vendor metadata.
for entry in "$unslop_src"/*; do
  cp -R "$entry" "$stage/unslop/"
done

rm -rf "$dest"
mv "$stage" "$dest"
trap - EXIT HUP INT TERM

echo "sync-skills: copied $count superpowers skills plus unslop to ${dest#"$repo_root"/}"
