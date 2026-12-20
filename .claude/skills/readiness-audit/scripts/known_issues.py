#!/usr/bin/env python3
"""Snapshot the tracker so findings can be checked against what is already known.

Usage: known_issues.py

Writes known_issues.tsv (number, state, closed-as, title) and tracker/<number>.md
(a header line, then the issue's text) for every issue, open and closed. Pull
requests are skipped.

Titles alone do not settle whether a difference is filed: minor ones sit inside
batch issues whose title only names an area. Search the bodies for the
construct or for a line of the repro:

    grep -l 'kbd:\\[' tracker/*.md
    grep -H -m1 '^<!--' $(grep -lF 'endif::[]' tracker/*.md)      # with state and title

Use the snapshot to brief sub-agents on what not to re-report, and as the first
pass when de-duplicating. Before filing, still search the live tracker for each
finding by its distinctive terms:

    gh api -X GET search/issues -f q='repo:OWNER/NAME is:issue <terms>' --jq '.items[] | [.number,.state,.title] | @tsv'

(`is:issue` is required: the search API rejects the query without it.)
"""
import json
import os
import shutil
import subprocess
import sys

from auditlib import HERE, config, usage

usage(__doc__)
repo = config()['gh_repo']
issues, page = [], 1
while True:
    r = subprocess.run(['gh', 'api', f'repos/{repo}/issues?state=all&per_page=100&page={page}'],
                       capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit(f'gh api failed on page {page}: {r.stderr.strip()[:300]}')
    items = json.loads(r.stdout)
    if not items:
        break
    issues += [it for it in items if 'pull_request' not in it]
    page += 1
issues.sort(key=lambda it: -it['number'])

tracker = os.path.join(HERE, 'tracker')
shutil.rmtree(tracker, ignore_errors=True)
os.makedirs(tracker)
with open(os.path.join(HERE, 'known_issues.tsv'), 'w', encoding='utf-8') as f:
    for it in issues:
        title = ' '.join(it['title'].split())
        reason = it.get('state_reason') or ''
        f.write(f"{it['number']}\t{it['state']}\t{reason}\t{title}\n")
        with open(os.path.join(tracker, f"{it['number']}.md"), 'w', encoding='utf-8') as g:
            g.write(f"<!-- #{it['number']} | {it['state']} | {reason or '-'} | {title} -->\n"
                    + (it.get('body') or '').replace('\r\n', '\n') + '\n')
opened = sum(1 for it in issues if it['state'] == 'open')
print(f'{len(issues)} issues ({opened} open) -> known_issues.tsv, tracker/')
