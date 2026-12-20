#!/usr/bin/env python3
"""Build issue drafts from a spec file, re-running every repro through both
implementations at build time so the outputs in the issue are the real ones.

Usage: mkissue.py <specs.py>        writes issues/<key>.title and issues/<key>.md

The build stops if a repro no longer differs. That check is the point: a repro
that was edited for readability, or that a fix landed for in the meantime, must
not reach the tracker with stale output pasted under it.

A spec file is Python that defines ISSUES, a list of dicts:

    ISSUES = [{
        'key': '03-entity-in-attr-value',          # file name stem; also the dedupe key for file_issues.sh
        'title': 'A character reference in an attribute value is escaped twice',
        'summary': '''One paragraph: what the author writes, what should happen, what happens.''',
        'repros': [
            {'src': ":x: &#8211;\\n\\n{x}\\n"},                       # minimal source, as a Python string
            {'src': "...", 'label': 'The same in a table cell'},    # optional heading for a further repro
            {'src': "...", 'tree': True},                           # also show the parser's block tree
            {'src': "...", 'flags': ['--unsafe']},                  # safe mode / --standalone for both sides
            {'src': "...", 'crlf': True},                           # run with CRLF line endings (written with \\n)
            {'src': "...", 'same_ok': True},                        # a control that is expected to match
        ],
        'cause': '''Why: what Asciidoctor does (file and method) and where the crate differs (path:line).''',
        'impact': '''Optional. Who hits this and how badly.''',
        'notes': '''Optional. Related cases, what is deliberate, what was not checked.''',
    }]

Tabs and trailing spaces go into the issue as they are. Where one matters, say
so in the summary, because nobody can see it in the rendered code block. A repro
that must not end in a newline is written without one in 'src'; the draft says
so under the block.

If the work directory has an issue_footer.md, its text is appended to every
body (for sessions that must sign what they post).
"""
import importlib.util
import os
import sys

from auditlib import HERE, Asciidoctor, body_only, config, crate, fenced, norm, to_crlf, usage

usage(__doc__, need_args=True)
cfg = config()
rb = Asciidoctor()
footer_path = os.path.join(HERE, 'issue_footer.md')
FOOTER = ('\n\n' + open(footer_path, encoding='utf-8').read().strip() + '\n') if os.path.exists(footer_path) else '\n'
dirty = ' plus uncommitted changes' if cfg.get('parser_dirty') else ''
tracked = cfg.get('asciidoctor_tracked') or cfg['asciidoctor_version']
RELEASE = ('the release this crate tracks' if tracked == cfg['asciidoctor_version']
           else f'the crate currently tracks {tracked}')
METHOD = (f"Found by differential testing against Asciidoctor {cfg['asciidoctor_version']} ({RELEASE}). Both sides ran in the same safe mode (`secure` unless a repro says otherwise). The crate's HTML "
          f"is embedded output from `asciidoc-html5` {cfg['html5_version']} over `asciidoc-parser` "
          f"{cfg['parser_version']} at `{cfg['parser_commit']}`{dirty}.")

spec = importlib.util.spec_from_file_location('specs', sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
os.makedirs(os.path.join(HERE, 'issues'), exist_ok=True)
for s in mod.ISSUES:
    parts = [s['summary'].strip(), '']
    for r in s['repros']:
        src, flags = r['src'], r.get('flags', [])
        standalone = '--standalone' in flags
        safe = next((f[2:] for f in flags if f in ('--unsafe', '--safe', '--server')), 'secure')
        run = to_crlf(src) if r.get('crlf') else src
        a, b = rb.html(run, safe, standalone), crate(run, *flags)
        if standalone:
            a, b = body_only(a), body_only(b)
        a, b = norm(a), norm(b)
        if a == b and not r.get('same_ok'):
            sys.exit(f"{s['key']}: this repro no longer differs, so the draft was not written:\n{src}")
        if r.get('label'):
            parts += [f"### {r['label']}", '']
        parts += [*fenced(src.rstrip('\n'), 'asciidoc'), '']
        # issue_repros.py reads these notes back when it re-runs a filed issue.
        if not src.endswith('\n'):
            parts += ['(no final newline)', '']
        if r.get('crlf'):
            parts += ['(saved with CRLF line endings)', '']
        if flags:
            parts += [f"(both sides run with `{' '.join(flags)}`)", '']
        if a == b:
            parts += ['(control: the two agree on this one)', '']
        parts += [f"Asciidoctor {cfg['asciidoctor_version']}:", '', *fenced(a, 'html'), '',
                  'asciidoc-parser:', '', *fenced(b, 'html'), '']
        if r.get('tree'):
            mode = [f for f in flags if f in ('--unsafe', '--safe', '--server')]
            parts += ['Parser block tree (context, attributes, rendered inline content, warnings):', '',
                      *fenced(crate(run, '--tree', *mode).rstrip('\n')), '']
    for sec in ('cause', 'impact', 'notes'):
        if s.get(sec):
            parts += [f'## {sec.capitalize()}', '', s[sec].strip(), '']
    parts += ['## How this was found', '', METHOD]
    body = '\n'.join(parts) + FOOTER
    with open(os.path.join(HERE, 'issues', f"{s['key']}.md"), 'w', encoding='utf-8') as f:
        f.write(body)
    with open(os.path.join(HERE, 'issues', f"{s['key']}.title"), 'w', encoding='utf-8') as f:
        f.write(s['title'])
    print(f"{s['key']}: {len(body)} bytes  {s['title']}")
