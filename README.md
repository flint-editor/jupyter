# Jupyter

Jupyter notebooks (`.ipynb`) in [flint](https://flint-editor.github.io/flint): the extension reads and writes the
files and runs their cells in the Jupyter kernels your Python environments have. A Rust program
built on [flint-ext](https://github.com/flint-editor/extension-protocol/tree/main/rust/flint-ext);
flint draws the notebook (cells, outputs, the toolbar and the keys of its notebook tab).

- **Open** a `.ipynb` file and it opens as a notebook. Saving writes nbformat 4 as Jupyter does,
  and a file nothing changed in is written back byte for byte; cell metadata and outputs flint
  cannot show are kept as they were.
- **Run cells** with Shift+Enter, the toolbar or a cell's `[ ]`. Outputs come as they are
  printed: streams, results, errors with their traceback, images (a matplotlib figure),
  displays that update, and HTML, Markdown, JSON and LaTeX as rich documents or readable text
  (an HTML table, such as a pandas DataFrame, as a table).
- **Interrupt** and **restart** the kernel from the toolbar or the palette.
- **Completion** in a Python cell comes from the running kernel, so it knows the
  names your earlier cells made.

The kernel is the notebook's own (its kernelspec, when installed), else the first Python with
`ipykernel` found in a `.venv`, `venv` or `env` folder next to the notebook or above it up to the
project, then `python3` or `python` on your PATH, then installed kernelspecs. The button at the
right of the notebook's toolbar picks another. Without any, run

```sh
python3 -m venv .venv
.venv/bin/python -m pip install ipykernel
```

in the project and run the cell again.

Install it from flint's Extensions page (the extensions button in the title bar): **Install from
GitHub…**, then `flint-editor/jupyter`. Or take `jupyter-TARGET.tar.gz` for your system from the
[latest release](https://github.com/flint-editor/jupyter/releases/latest) and use **Install** >
**From an Archive**. It needs flint 0.18 (extension protocol 1.1: notebooks).

## Install in flint

1. Click the **extensions button** in flint's title bar (or open the Extensions page from the command
   palette).
2. Choose **Install from GitHub…** and enter `flint-editor/jupyter` (the repository URL
   `https://github.com/flint-editor/jupyter` works too; `flint-editor/jupyter@vX.Y.Z` pins a version).
3. flint downloads the latest release's archive for your system, checks it against the release's
   `sha256sums.txt`, shows the version and what the extension asks to do, and asks. Click
   **Add extension**.

Or find it under **Browse** on the Extensions page: it is listed in the
[flint-editor/extensions](https://github.com/flint-editor/extensions) index. Without network access,
download `jupyter-TARGET.tar.gz` for your system (`linux-x86_64`, `macos-arm64` or `windows-x64`) from
the [latest release](https://github.com/flint-editor/jupyter/releases/latest) and use **Install from
archive…**.

It is installed into `~/.config/flint/extensions/flint-editor/jupyter/` (`%APPDATA%\flint\extensions\flint-editor\jupyter\`
on Windows). **Remove** on its page uninstalls it.

## Updates

flint checks for extension updates once a day. A version listed in the
[flint-editor/extensions](https://github.com/flint-editor/extensions) index is installed by itself
when it asks for no more access than the installed one; otherwise its page offers **Update**.
Releasing a new version here is enough: the index picks it up within the hour (see Releasing).

## Permissions

It reads the notebooks you open, your project (for its Python environments) and your home folder
(installed kernelspecs). It runs `python3` or `python` only to see which environments have
ipykernel. Kernels run as you, outside the extension's sandbox: the first time it starts one in a
project, flint shows the command and asks; **Forget** on the extension's page takes that back. A
kernel listens on the loopback network, where the extension talks to it (ZeroMQ over TCP); the
extension uses the network for nothing else.

## Build and test

```sh
cargo test              # .ipynb round trips, HTML outputs, kernel message parts
cargo build --release
tests/run.sh [FLINT]    # headless with a real kernel, against the flint on your PATH
tests/check.sh          # the protocol's conformance checker (needs Go)
```

`tests/run.sh` builds the extension into `bin/` and runs `tests/real.py`: a notebook opened in a
headless flint, its cells run in an ipykernel flint starts after asking (a stream and a result, a
matplotlib figure, an exception, an interrupt, an updated display, HTML and JSON), completion from
the kernel, a save nbformat validates and a restart. Set `JUPYTER_TEST_PROJECT` to a project
whose `.venv` has ipykernel, matplotlib and nbformat; without it the script makes one with pip.
A tag `vX.Y.Z` equal to `version` in `extension.ini` builds Linux, macOS and Windows on their own
runners and publishes what Install from GitHub takes.

## Releasing

1. Raise `version` in `extension.ini` (for example `version = 1.2.3`) and commit it to `main`.
2. Tag that commit with the same version and push the tag:

   ```sh
   git tag v1.2.3
   git push origin v1.2.3
   ```

The release workflow (`.github/workflows/release.yml`) builds the program on Linux, macOS and
Windows runners, packs each as `jupyter-TARGET.tar.gz` (the extension's files at the top level, no
links) and publishes them with `sha256sums.txt` and a build attestation. The workflow fails when the tag is not `v` + the manifest's `version`.

Within the hour the [flint-editor/extensions](https://github.com/flint-editor/extensions) index's
`bump` workflow pins the new release (its tag, commit and archive digests) and publishes a new
index, and every flint that has the extension installed updates to it on its next daily check.
