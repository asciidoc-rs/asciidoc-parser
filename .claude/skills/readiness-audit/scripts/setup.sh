#!/usr/bin/env bash
# Usage: setup.sh <workdir>
#
# Prepares an audit work directory OUTSIDE the repository:
#   * copies the audit scripts and the seed probes into it,
#   * makes sure the reference Asciidoctor release is installed,
#   * builds `difftool` (asciidoc-html5 over the parser source in this checkout),
#   * writes audit.json (versions and paths the other scripts read),
#   * runs a one-probe smoke test through both implementations.
#
# Re-running it on an existing work directory refreshes the scripts, resolves the
# converter again and rebuilds the tool. Corpus and output folders already there
# are left alone, so they still describe whatever revision produced them:
# run_corpus.sh and asciidoctor_changes.py extract the corpus afresh when they run.
#
# Environment overrides:
#   AUDIT_REPO_ROOT            repository root to audit (default: the checkout this skill is
#                              in). Point it at a `git worktree` to audit another commit.
#   AUDIT_ASCIIDOCTOR_VERSION  reference release (default: the one the crate tracks, which is
#                              ASCIIDOCTOR_VERSION in parser/src/lib.rs). Set it to a newer
#                              release to audit the crate against that one before the bump.
#   AUDIT_HTML5_VERSION        asciidoc-html5 version requirement on crates.io (default: newest)
#   AUDIT_HTML5_SRC            use this local asciidoc-html5 checkout instead of crates.io
set -euo pipefail

[ $# -eq 1 ] || { echo "usage: setup.sh <workdir>" >&2; exit 2; }
SKILL="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO="${AUDIT_REPO_ROOT:-$(git -C "$SKILL" rev-parse --show-toplevel)}"
# Absolute, because it is written into Cargo manifests under the work directory,
# where a relative path would point somewhere else.
REPO="$(cd "$REPO" 2>/dev/null && pwd)" || { echo "AUDIT_REPO_ROOT is not a directory: ${AUDIT_REPO_ROOT:-}" >&2; exit 2; }
mkdir -p "$1"
W="$(cd "$1" && pwd)"
case "$W/" in
  "$REPO"/*) echo "The work directory must be outside the repository ($REPO), so the audit leaves the tree clean." >&2; exit 2 ;;
esac
[ -f "$REPO/parser/Cargo.toml" ] || { echo "No parser/Cargo.toml under $REPO" >&2; exit 2; }

echo "== Copying scripts and seed probes to $W"
cp "$SKILL"/scripts/*.py "$SKILL"/scripts/*.rb "$SKILL"/scripts/*.sh "$W"/
rm -f "$W/setup.sh"
mkdir -p "$W/probes" "$W/difftool" "$W/issues"
cp "$SKILL"/probes/* "$W/probes/"
rm -rf "$W/difftool/src"
cp -r "$SKILL/scripts/difftool/src" "$W/difftool/src"

echo "== Reference Asciidoctor"
command -v ruby >/dev/null || { echo "Ruby is required to run the reference Asciidoctor. Install Ruby, then re-run." >&2; exit 1; }
# The release the crate tracks: the constant the crate reports as `asciidoctor-version`
# (the release-watch workflow reads the same line), else the vendored suite's README.
TRACKED="$(sed -nE 's/^pub\(crate\) const ASCIIDOCTOR_VERSION: &str = "([^"]+)";.*/\1/p' "$REPO/parser/src/lib.rs" | head -1)"
[ -n "$TRACKED" ] || TRACKED="$(grep -oE 'v[0-9]+\.[0-9]+\.[0-9]+' "$REPO/ref/asciidoctor/README.md" | head -1 | tr -d v)"
WANT="${AUDIT_ASCIIDOCTOR_VERSION:-$TRACKED}"
[ -n "$WANT" ] || { echo "Could not read the tracked Asciidoctor version from parser/src/lib.rs; set AUDIT_ASCIIDOCTOR_VERSION." >&2; exit 1; }
have_gem() { ruby -e 'begin; gem "asciidoctor", "= #{ARGV[0]}"; require "asciidoctor"; print Asciidoctor::VERSION; rescue LoadError; end' "$WANT" 2>/dev/null || true; }
if [ "$(have_gem)" != "$WANT" ]; then
  gem install asciidoctor -v "$WANT" --no-document || gem install --user-install asciidoctor -v "$WANT" --no-document
fi
[ "$(have_gem)" = "$WANT" ] || { echo "Asciidoctor $WANT is not available after gem install." >&2; exit 1; }
echo "asciidoctor $WANT"
[ "$WANT" = "$TRACKED" ] || echo "NOTE: the crate tracks Asciidoctor ${TRACKED:-?}; this audit compares it with $WANT."

echo "== Converter source (asciidoc-html5)"
if [ -n "${AUDIT_HTML5_SRC:-}" ]; then
  HTML5_ORIGIN="$AUDIT_HTML5_SRC"
  rm -rf "$W/html5-src"; mkdir -p "$W/html5-src"
  (cd "$AUDIT_HTML5_SRC" && tar --exclude=./target --exclude=./.git -cf - .) | (cd "$W/html5-src" && tar -xf -)
else
  HTML5_ORIGIN="crates.io"
  mkdir -p "$W/_fetch/src"
  printf 'fn main() {}\n' > "$W/_fetch/src/main.rs"
  cat > "$W/_fetch/Cargo.toml" <<EOF
[package]
name = "fetch"
version = "0.0.0"
edition = "2021"
publish = false

[dependencies]
asciidoc-html5 = "${AUDIT_HTML5_VERSION:-*}"

[workspace]
EOF
  # Without this, a re-run keeps whatever release an earlier run locked.
  rm -f "$W/_fetch/Cargo.lock"
  (cd "$W/_fetch" && cargo metadata --format-version 1 > meta.json)
  SRC="$(python3 -c '
import json, os, sys
m = json.load(open(sys.argv[1]))
ps = [p for p in m["packages"] if p["name"] == "asciidoc-html5"]
print(os.path.dirname(ps[0]["manifest_path"]))' "$W/_fetch/meta.json")"
  rm -rf "$W/html5-src"
  cp -r "$SRC" "$W/html5-src"
  chmod -R u+w "$W/html5-src"
fi

# Point the converter at the parser in this checkout. A path dependency (not a
# [patch]) is used on purpose: a patch is silently ignored when the local parser
# version no longer satisfies the converter's requirement, and the comparison
# would then run against the *published* parser without saying so.
python3 - "$W/html5-src/Cargo.toml" "$REPO/parser" <<'EOF'
import re, sys
path, parser = sys.argv[1], sys.argv[2]
text = open(path, encoding='utf-8').read()
dep = f'path = "{parser}"'
changed = False

def table(m):
    global changed
    changed = True
    keep = [l for l in m.group(2).split('\n')
            if l.strip() and not re.match(r'\s*(version|path|registry|registry-index|git|branch|rev|tag|workspace)\s*=', l)]
    return m.group(1) + '\n'.join([dep] + keep) + '\n\n'

text = re.sub(r'(\[dependencies\.asciidoc-parser\]\n)(.*?)(?=\n\[|\Z)', table, text, flags=re.S)
if not changed:
    def inline(m):
        global changed
        changed = True
        rest = m.group(1)
        extra = ''
        if rest.strip().startswith('{'):
            body = rest.strip()[1:-1]
            parts = [p.strip() for p in re.split(r',(?![^\[]*\])', body) if p.strip()]
            parts = [p for p in parts if not re.match(r'(version|path|registry|git|branch|rev|tag|workspace)\s*=', p)]
            extra = ''.join(', ' + p for p in parts)
        return f'asciidoc-parser = {{ {dep}{extra} }}'
    text = re.sub(r'^asciidoc-parser\s*=\s*(.+)$', inline, text, count=1, flags=re.M)
if not changed:
    sys.exit(f'Could not find the asciidoc-parser dependency in {path}; edit it by hand to: asciidoc-parser = {{ {dep} }}')
open(path, 'w', encoding='utf-8').write(text)
EOF

cat > "$W/difftool/Cargo.toml" <<EOF
[package]
name = "difftool"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
asciidoc-html5 = { path = "../html5-src" }
asciidoc-parser = { path = "$REPO/parser" }

[workspace]
EOF

echo "== Building difftool (release; a few minutes the first time)"
if ! (cd "$W/difftool" && cargo build --release > "$W/build.log" 2>&1); then
  tail -25 "$W/build.log" >&2
  if grep -qF -- "--> $REPO/parser/" "$W/build.log"; then
    cat >&2 <<EOF

The build failed inside the parser itself ($REPO/parser), so this checkout does
not compile as a library. \`cargo test\` can still pass when the missing item is
\`#[cfg(test)]\`-only; confirm with \`cargo check -p asciidoc-parser\` in the
repository. Report that to the user before anything else. To audit meanwhile,
build against the last commit that compiles, without touching this checkout:
    git -C $REPO worktree add --detach <dir-outside-the-repo> <commit>
    AUDIT_REPO_ROOT=<dir-outside-the-repo> bash $SKILL/scripts/setup.sh $W
and say in the report which commit was audited. (\`git worktree remove\` it afterwards.)
EOF
  else
    cat >&2 <<EOF

The build failed (full log: $W/build.log). If the errors are inside html5-src,
the converter release does not compile against the parser in this checkout (the
parser API moved on). Use a newer converter: clone the asciidoc-html5 repository
and re-run with AUDIT_HTML5_SRC=<clone>, or pin an older/newer release with
AUDIT_HTML5_VERSION. If the errors are in difftool/src, a parser API the tool
calls was renamed: fix the copy in $W/difftool/src (it is small) and update the
skill's copy to match.
EOF
  fi
  exit 1
fi
tail -2 "$W/build.log"

echo "== Checking that the build uses the parser in this checkout"
(cd "$W/difftool" && cargo metadata --format-version 1) | python3 -c '
import json, os, sys
m = json.load(sys.stdin)
want = os.path.realpath(sys.argv[1])
ps = [p for p in m["packages"] if p["name"] == "asciidoc-parser"]
got = [os.path.realpath(os.path.dirname(p["manifest_path"])) for p in ps]
if got != [want]:
    sys.exit(f"difftool links asciidoc-parser from {got}, expected only {want}")
h = [p for p in m["packages"] if p["name"] == "asciidoc-html5"][0]
json.dump({"parser_version": ps[0]["version"], "html5_version": h["version"]}, open(sys.argv[2], "w"))
' "$REPO/parser" "$W/_versions.json"

python3 - "$W" "$REPO" "$WANT" "$HTML5_ORIGIN" "$TRACKED" <<'EOF'
import datetime, json, os, re, subprocess, sys
w, repo, asciidoctor, origin, tracked = sys.argv[1:6]
v = json.load(open(os.path.join(w, '_versions.json')))
os.remove(os.path.join(w, '_versions.json'))
def git(*a):
    return subprocess.run(['git', '-C', repo, *a], capture_output=True, text=True).stdout.strip()
remote = git('remote', 'get-url', 'origin')
m = re.search(r'github\.com[:/]+([^/]+/[^/]+?)(?:\.git)?/?$', remote)
cfg = {
    'repo': repo,
    'gh_repo': m.group(1) if m else 'asciidoc-rs/asciidoc-parser',
    'parser_version': v['parser_version'],
    'parser_commit': git('rev-parse', '--short', 'HEAD'),
    'parser_dirty': bool(git('status', '--porcelain', '--', 'parser')),
    'asciidoctor_version': asciidoctor,
    'asciidoctor_tracked': tracked or asciidoctor,
    'html5_version': v['html5_version'],
    'html5_origin': origin,
    'created': datetime.date.today().isoformat(),
}
json.dump(cfg, open(os.path.join(w, 'audit.json'), 'w'), indent=2)
print(json.dumps(cfg, indent=2))
EOF

echo "== Smoke test"
printf '@@@ smoke\n*bold* and `mono`\n' > "$W/_smoke.txt"
OUT="$(cd "$W" && python3 pairs.py -v _smoke.txt)"
rm -f "$W/_smoke.txt"
echo "$OUT"
echo "$OUT" | grep -q '1/1 identical' || { echo "Smoke test failed: the two implementations disagree on a trivial paragraph, so the harness is not working." >&2; exit 1; }
echo "Ready. Run the audit scripts from $W"
