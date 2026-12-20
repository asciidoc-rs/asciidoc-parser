#!/usr/bin/env bash
# Usage: run_corpus.sh
#
# The corpus run, start to finish:
#   1. extract the AsciiDoc inputs the repository contains (extract_corpus.py;
#      its header says which forms it picks up and which it leaves out),
#   2. convert each with the crate (difftool) and with Asciidoctor (rb_convert.rb),
#   3. compare, and tag the differences that use out-of-scope features,
#   4. convert a CRLF copy of the corpus with the crate and list the inputs
#      whose output changes with the line ending alone.
#
# Results: corpus/, out_rs/, out_rb/, difflist.tsv, classified.tsv,
# crlf_sensitive.tsv. The tallies are printed at the end and saved to
# corpus_tally.txt. Takes several minutes; run it in the background and carry on
# with the housekeeping phase meanwhile.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

# crate_run <manifest> <outdir>: the batch tool exits 42 when its watchdog sees
# one input run for more than 20 seconds; record that input and resume after it.
crate_run() {
  local start=0 err rc i
  rm -rf "$2"
  while :; do
    set +e
    err=$(difftool/target/release/difftool "$1" "$2" "$start" 2>&1 >/dev/null)
    rc=$?
    set -e
    [ $rc -eq 0 ] && break
    if [ $rc -eq 42 ]; then
      i=$(printf '%s\n' "$err" | sed -n 's/^HANG //p' | tail -1)
      echo "PANIC: hang (no result after 20 seconds)" > "$2/$i.html"
      echo "   input $i hangs"
      start=$((i + 1))
    else
      echo "difftool failed (exit $rc): $err" >&2
      exit 1
    fi
  done
}

python3 extract_corpus.py
total=$(wc -l < corpus/manifest.txt)

echo "== crate ($total inputs)"
crate_run corpus/manifest.txt out_rs

echo "== asciidoctor ($total inputs)"
rm -rf out_rb
ruby rb_convert.rb corpus/manifest.txt out_rb

echo "== compare"
python3 compare.py --list > difflist.tsv 2> corpus_tally.txt
python3 classify.py 2> classify_tally.txt
cat corpus_tally.txt
echo "differences by kind and out-of-scope tag ('-' = none spotted):"
cat classify_tally.txt

echo "== CRLF self-check (crate only)"
python3 - <<'PY'
import os, shutil
shutil.rmtree('corpus_crlf', ignore_errors=True)
out = []
for p in open('corpus/manifest.txt').read().split('\n'):
    if not p:
        continue
    q = os.path.join('corpus_crlf', os.path.basename(os.path.dirname(p)), os.path.basename(p))
    os.makedirs(os.path.dirname(q), exist_ok=True)
    with open(p, 'rb') as f:
        data = f.read().replace(b'\r\n', b'\n').replace(b'\n', b'\r\n')
    with open(q, 'wb') as f:
        f.write(data)
    out.append(os.path.abspath(q))
with open('corpus_crlf/manifest.txt', 'w') as f:
    f.write('\n'.join(out) + '\n')
PY
crate_run corpus_crlf/manifest.txt out_rs_crlf
python3 - <<'PY'
# Asciidoctor strips the carriage return from every line, so its output does not
# depend on the line ending. An input whose crate output changes between the LF
# and CRLF copies is therefore a line-ending bug (confirm with `pairs.py --crlf`
# or repro.py before reporting, since that is the two-sided check).
import re
clock = re.compile(r'\d{2}:\d{2}:\d{2}')
origin = open('corpus/origin.txt').read().split('\n')
n = sum(1 for l in open('corpus/manifest.txt') if l.strip())
rows = []
for i in range(n):
    try:
        a = open(f'out_rs/{i}.html', encoding='utf-8', errors='replace').read()
        b = open(f'out_rs_crlf/{i}.html', encoding='utf-8', errors='replace').read()
    except FileNotFoundError:
        continue
    # The two copies are converted at different moments; clock attributes are noise.
    a, b = clock.sub('TIME', a), clock.sub('TIME', b)
    if a == b:
        continue
    la, lb = a.split('\n'), b.split('\n')
    first = next(((x, y) for x, y in zip(la, lb) if x != y), (la[-1] if la else '', lb[-1] if lb else ''))
    rows.append(f'{i}\t{origin[i]}\t-{first[0][:110]} || +{first[1][:110]}')
with open('crlf_sensitive.tsv', 'w', encoding='utf-8') as f:
    f.write('\n'.join(rows) + ('\n' if rows else ''))
print(f'{len(rows)} of {n} inputs render differently with CRLF line endings -> crlf_sensitive.tsv')
PY
