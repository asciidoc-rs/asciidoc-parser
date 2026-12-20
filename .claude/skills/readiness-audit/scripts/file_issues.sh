#!/usr/bin/env bash
# Usage: file_issues.sh <key> [<key> ...]
#
# Creates one GitHub issue per key from issues/<key>.title and issues/<key>.md
# (as written by mkissue.py, or by hand for findings that are not differential).
# Each filed key is recorded in issues/filed.tsv, and a key already recorded
# there is skipped, so an interrupted run can simply be repeated.
#
# This publishes to the public tracker and cannot be undone. Run it only for
# drafts the user asked to have filed, and never for a finding that falls under
# SECURITY.md (see the skill's references/filing-issues.md).
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
REPO_SLUG="$(python3 -c 'import json; print(json.load(open("audit.json"))["gh_repo"])')"
for key in "$@"; do
  if grep -q "^$key	" issues/filed.tsv 2>/dev/null; then echo "skip $key (already filed)"; continue; fi
  [ -f "issues/$key.md" ] && [ -f "issues/$key.title" ] || { echo "MISSING draft for $key"; continue; }
  url=$(gh api "repos/$REPO_SLUG/issues" -f title="$(cat "issues/$key.title")" -F body=@"issues/$key.md" --jq '.html_url') || { echo "FAILED $key"; continue; }
  printf '%s\t%s\t%s\n' "$key" "$url" "$(cat "issues/$key.title")" >> issues/filed.tsv
  echo "$key -> $url"
  sleep 2
done
