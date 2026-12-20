"""Shared helpers for the audit scripts.

The scripts run from the audit work directory (setup.sh copies them there) and
treat that directory as home: corpus, outputs, probes and the built difftool all
sit next to them.
"""
import json
import os
import re
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ONE = os.path.join(HERE, 'difftool', 'target', 'release', 'one')
INCFILE = os.path.join(HERE, 'difftool', 'target', 'release', 'incfile')


def usage(doc, need_args=False):
    """Print the script's docstring for -h/--help (or when required arguments are missing)."""
    if '-h' in sys.argv or '--help' in sys.argv or (need_args and len(sys.argv) < 2):
        print(doc.strip())
        raise SystemExit(0)


def config():
    path = os.path.join(HERE, 'audit.json')
    if not os.path.exists(path):
        raise SystemExit('audit.json not found next to this script. Run the skill\'s scripts/setup.sh <workdir> '
                         'first, then run the copies of the scripts inside that work directory.')
    with open(path, encoding='utf-8') as f:
        return json.load(f)


_ESC = re.compile(r'⟦U\+([0-9A-Fa-f]{4,6})⟧')


def decode(text):
    """Probe files spell invisible characters visibly so that editors and git
    cannot strip or mangle them: ␠ is a space, ␉ is a tab, and ⟦U+XXXX⟧ is that
    code point (⟦U+000D⟧ for a carriage return, ⟦U+FEFF⟧ for a BOM, ...).
    A probe that ends with <<NONL>> has no final newline."""
    if text.endswith('<<NONL>>\n'):
        text = text[:-len('<<NONL>>\n')]
    text = text.replace('␠', ' ').replace('␉', '\t')
    return _ESC.sub(lambda m: chr(int(m.group(1), 16)), text)


def norm(html):
    """Blank lines are not significant when comparing the two HTML outputs."""
    return '\n'.join(line for line in html.split('\n') if line.strip())


_CLOCK = re.compile(r'\d{2}:\d{2}:\d{2}')


def mask_clock(html):
    """Two runs of one input happen at different moments; hide clock values so
    `{localtime}` and friends do not count as a difference."""
    return _CLOCK.sub('TIME', html)


def to_lf(src):
    return src.replace('\r\n', '\n')


def to_crlf(src):
    return to_lf(src).replace('\n', '\r\n')


def fenced(text, lang=''):
    """A Markdown code block for `text`. The fence is longer than any run of
    backticks in the text, so AsciiDoc that has its own ``` blocks stays whole."""
    fence = '`' * max(3, max((len(run) for run in re.findall(r'`+', text)), default=0) + 1)
    return [fence + lang, text, fence]


def body_only(html):
    """For standalone output: keep the <body>, drop the clock-dependent footer line."""
    m = re.search(r'<body.*?</body>', html, re.S)
    text = m.group(0) if m else html
    return '\n'.join(line for line in text.split('\n') if 'Last updated' not in line)


def read_probes(path):
    """A probe file is a sequence of probes, each introduced by a line `@@@ <label>`.
    Returns [(label, source)] with the visible-whitespace spelling still in place."""
    probes, label, buf = [], None, []
    with open(path, encoding='utf-8') as f:
        for line in f.read().split('\n'):
            if line.startswith('@@@'):
                if label is not None:
                    probes.append((label, '\n'.join(buf).rstrip('\n') + '\n'))
                label, buf = line[3:].strip(), []
            else:
                buf.append(line)
    if label is not None:
        probes.append((label, '\n'.join(buf).rstrip('\n') + '\n'))
    return probes


class Asciidoctor:
    """A long-lived Ruby process, so that a few hundred probes do not each pay
    Ruby's start-up cost."""

    def __init__(self, version=None):
        """`version` overrides the release recorded in audit.json (the gem must be installed)."""
        self.proc = None
        self.env = dict(os.environ, AUDIT_RB_VERSION=version) if version else None

    def _start(self):
        self.proc = subprocess.Popen(['ruby', os.path.join(HERE, 'rb_server.rb')], stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, text=True, encoding='utf-8', env=self.env)

    def html(self, src, safe='secure', standalone=False):
        if self.proc is None or self.proc.poll() is not None:
            self._start()
        try:
            self.proc.stdin.write(json.dumps({'src': src, 'safe': safe, 'standalone': standalone}) + '\n')
            self.proc.stdin.flush()
            line = self.proc.stdout.readline()
            return json.loads(line)['html']
        except (BrokenPipeError, json.JSONDecodeError, KeyError):
            self.proc = None
            return 'EXCEPTION: the Asciidoctor process died on this input'


def crate(src, *flags, binary=ONE, timeout=20):
    """Run the crate side on one source string. A panic or a hang is reported in
    the output text, because both are findings in their own right."""
    tmp = tempfile.NamedTemporaryFile('w', suffix='.adoc', delete=False, dir=HERE, encoding='utf-8', newline='')
    try:
        tmp.write(src)
        tmp.close()
        try:
            r = subprocess.run([binary, *flags, tmp.name], capture_output=True, text=True, encoding='utf-8',
                               errors='replace', timeout=timeout)
        except subprocess.TimeoutExpired:
            return f'HANG: no result after {timeout} seconds'
        if r.returncode != 0:
            first = (r.stderr.strip().split('\n') or [''])[0]
            return f'PANIC: exit {r.returncode}: {first[:300]}'
        return r.stdout
    finally:
        os.unlink(tmp.name)
