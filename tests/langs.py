#!/usr/bin/env python3
"""The jupyter extension's other languages in flint, each with its real kernel when this computer
has it (skipped otherwise): a notebook whose kernelspec names the language opens with its cells in
that language, a cell runs in the language's kernel (Deno for TypeScript, evcxr for Rust, gonb for
Go, tslab for Node.js) and its result shows; a notebook in a language whose kernel is missing fails
the run saying so instead of running it in Python.

    FLINT=/path/to/flint JUPYTER_TEST_PROJECT=/any/folder python3 tests/langs.py
"""
import json
import os
from pathlib import Path
import shutil
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import real  # noqa: E402

HOME = Path(os.path.expanduser('~'))
KERNELS = HOME / '.flint/kernels'


def notebook(spec, display, language, *sources):
    return {'cells': [real.code(s) for s in sources],
            'metadata': {'kernelspec': {'display_name': display, 'language': language, 'name': spec}},
            'nbformat': 4, 'nbformat_minor': 5}


def have(name, *dirs):
    return any((Path(d) / name).is_file() for d in dirs) or shutil.which(name)


@unittest.skipUnless(real.FLINT and real.PROJECT, 'set FLINT and JUPYTER_TEST_PROJECT')
class Languages(real.RealKernel):
    def setUp(self):
        super().setUp()
        # what installing gonb leaves in the extension's state folder: the shell's PATH (with go)
        state = self.state / 'flint/extensions/flint-editor--jupyter'
        state.mkdir(parents=True, exist_ok=True)
        (state / 'go-path').write_text(os.environ['PATH'])

    def run_one(self, name, spec, display, language, source, want, label, shown_lang):
        nb = self.sub / f'{name}.ipynb'
        nb.write_text(json.dumps(notebook(spec, display, language, source), indent=1))
        self.command('open ' + str(nb))
        out = self.wait_for(lambda o: f'kernel={display}' in o, 15)
        self.assertEqual(real.field(out, 0, 'lang'), shown_lang, out)
        self.command('nb-run 0')
        self.approve()
        out = self.wait_for(lambda o: real.field(o, 0, 'state') in ('done', 'failed'), 300)
        outs = ''.join(self.command(f'print-nb-output 0 {i}')
                       for i in range(int(real.field(out, 0, 'outputs'))))
        self.assertEqual(real.field(out, 0, 'state'), 'done', outs)
        self.assertIn('kernel=' + label, out)
        self.assertIn(want, outs)
        return out

    @unittest.skipUnless(have('deno', '/opt/homebrew/bin', HOME / '.deno/bin'), 'no deno')
    def test_typescript_in_deno(self):
        self.run_one('ts', 'deno', 'Deno', 'typescript',
                     'const xs: number[] = [1, 2, 3];\nxs.reduce((a, b) => a + b) * 7', '42',
                     'TypeScript \u00b7 Deno', 'TypeScript')

    @unittest.skipUnless(have('evcxr_jupyter', KERNELS / 'rust/bin', HOME / '.cargo/bin'), 'no evcxr')
    def test_rust_in_evcxr(self):
        self.run_one('rs', 'rust', 'Rust', 'rust',
                     'let xs = vec![1u32, 2, 3];\nxs.iter().sum::<u32>() * 7', '42',
                     'Rust \u00b7 evcxr', 'Rust')

    @unittest.skipUnless(have('gonb', KERNELS / 'go/bin', HOME / 'go/bin'), 'no gonb')
    def test_go_in_gonb(self):
        self.run_one('go', 'gonb', 'Go (gonb)', 'go',
                     'import "fmt"\n\n%%\nfmt.Println(6 * 7)', '42', 'Go \u00b7 gonb', 'Go')

    @unittest.skipUnless((KERNELS / 'node/node_modules/tslab/bin/tslab').is_file(), 'no tslab')
    def test_typescript_in_node(self):
        self.run_one('node', 'tslab', 'TypeScript', 'typescript',
                     'const xs: number[] = [1, 2, 3];\nxs.reduce((a, b) => a + b) * 7', '42',
                     'Node.js \u00b7 tslab', 'TypeScript')

    def test_missing_kernel_says_so(self):
        nb = self.sub / 'cobol.ipynb'
        nb.write_text(json.dumps(notebook('cobol', 'COBOL', 'cobol', 'DISPLAY "HI".'), indent=1))
        self.command('open ' + str(nb))
        self.wait_for(lambda o: 'kernel=COBOL' in o, 15)
        self.command('nb-run 0')
        out = self.state_of(0, 'failed', 30)
        o = self.command('print-nb-output 0 0')
        self.assertIn('No kernel for cobol', o)
        self.assertNotIn('pid=', self.command('print-nb-exec'))


if __name__ == '__main__':
    suite = unittest.TestSuite(Languages(n) for n in unittest.TestLoader().getTestCaseNames(Languages)
                               if n in Languages.__dict__)
    sys.exit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())
