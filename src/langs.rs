//! The languages flint knows a Jupyter kernel for besides Python: where each kernel is looked
//! for, how it starts, and the shell line that installs it. Kernels flint installs live under
//! `~/.flint/kernels/LANG`; the install lines run in a terminal tab, as the user.

use crate::kernel::{on_path, real_home, Candidate, Group};
use std::path::{Path, PathBuf};

/// One language's kernel.
pub struct Lang {
    /// The key of its folder under `~/.flint/kernels` and of its row.
    pub key: &'static str,
    /// The pick list's name.
    pub name: &'static str,
    /// The kernel ("Deno", "evcxr").
    pub kernel: &'static str,
    /// nbformat's kernelspec name and language.
    pub spec: &'static str,
    pub language: &'static str,
}

pub const LANGS: &[Lang] = &[
    Lang {
        key: "deno",
        name: "TypeScript",
        kernel: "Deno",
        spec: "deno",
        language: "typescript",
    },
    Lang {
        key: "node",
        name: "Node.js",
        kernel: "tslab",
        spec: "tslab",
        language: "typescript",
    },
    Lang {
        key: "rust",
        name: "Rust",
        kernel: "evcxr",
        spec: "rust",
        language: "rust",
    },
    Lang {
        key: "go",
        name: "Go",
        kernel: "gonb",
        spec: "gonb",
        language: "go",
    },
    Lang {
        key: "mojo",
        name: "Mojo",
        kernel: "a Mojo kernelspec",
        spec: "mojo",
        language: "mojo",
    },
];

/// A word quoted for /bin/sh.
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./=:@%+,".contains(&b))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// `~/.flint/kernels`, where flint's own kernel installs go.
pub fn kernels_home() -> Option<PathBuf> {
    real_home().map(|h| h.join(".flint").join("kernels"))
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// A program: in the folders given first, then on PATH, then where such tools usually are (an
/// extension's PATH is shorter than the user's).
pub fn find_bin(name: &str, first: &[PathBuf]) -> Option<PathBuf> {
    for d in first {
        let p = d.join(exe(name));
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(p) = on_path(name) {
        return Some(p);
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(h) = real_home() {
        for d in [".deno/bin", ".cargo/bin", "go/bin", ".local/bin", "bin"] {
            dirs.push(h.join(d));
        }
    }
    if !cfg!(windows) {
        for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
            dirs.push(PathBuf::from(d));
        }
    }
    dirs.into_iter()
        .map(|d| d.join(exe(name)))
        .find(|p| p.is_file())
}

fn base(l: &Lang) -> Candidate {
    Candidate {
        label: format!("{} \u{b7} {}", l.name, l.kernel),
        argv: Vec::new(),
        spec_name: l.spec.to_string(),
        display_name: match l.key {
            "deno" => "Deno".to_string(),
            "node" => "TypeScript".to_string(),
            "go" => "Go (gonb)".to_string(),
            _ => l.name.to_string(),
        },
        language: l.language.to_string(),
        problem: String::new(),
        signal_interrupt: true,
        env: Vec::new(),
        group: Group::Language,
        name: l.name.to_string(),
        detail: l.kernel.to_string(),
        install: None,
    }
}

fn missing(mut c: Candidate, what: &str, install: Option<String>) -> Candidate {
    c.problem = what.to_string();
    c.detail = format!("{} \u{b7} not installed", c.detail);
    c.install = install;
    c
}

/// The extension's own state folder, which it can read whatever its sandbox allows elsewhere.
pub fn state_dir() -> Option<PathBuf> {
    std::env::var_os("FLINT_STATE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// The PATH the user's shell had when gonb was installed (the install line saves it): gonb needs
/// go, goimports and gopls on its PATH.
fn saved_go_path(home: &Path) -> Option<String> {
    let files = [state_dir().map(|d| d.join("go-path")), Some(home.join("go/path"))];
    files
        .into_iter()
        .flatten()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty())
}

/// The install line of a language, or None when flint cannot install it (Mojo; any on Windows,
/// where these sh lines do not run: install the kernel yourself there).
pub fn install_line(key: &str, home: &Path) -> Option<String> {
    if cfg!(windows) {
        return None;
    }
    let d = |sub: &str| sh_quote(&home.join(sub).display().to_string());
    match key {
        "deno" => Some("curl -fsSL https://deno.land/install.sh | sh".to_string()),
        "node" => Some(format!("npm install --prefix {} tslab", d("node"))),
        "rust" => Some(format!(
            "cargo install --locked evcxr_jupyter --root {} || {{ echo; echo \"If this says a newer rustc is needed: run 'rustup update' and install again.\"; exit 1; }}",
            d("rust")
        )),
        // gonb looks for goimports and gopls on PATH: they go beside it, and the PATH the kernel
        // gets is the one this shell has, with that folder first
        "go" => Some(format!(
            "mkdir -p {bin} && GOBIN={bin} go install github.com/janpfeifer/gonb@latest && GOBIN={bin} go install golang.org/x/tools/cmd/goimports@latest && GOBIN={bin} go install golang.org/x/tools/gopls@latest && printf %s \"$PATH\" > {path}{state}",
            bin = d("go/bin"),
            path = d("go/path"),
            state = state_dir()
                .map(|s| format!(
                    " && printf %s \"$PATH\" > {}",
                    sh_quote(&s.join("go-path").display().to_string())
                ))
                .unwrap_or_default()
        )),
        _ => None,
    }
}

/// One candidate per language, startable or with what is missing.
pub fn candidates() -> Vec<Candidate> {
    let home = kernels_home().unwrap_or_else(|| PathBuf::from(".flint/kernels"));
    let conn = "{connection_file}".to_string();
    let mut out = Vec::new();
    for l in LANGS {
        let mut c = base(l);
        let install = install_line(l.key, &home);
        match l.key {
            "deno" => match find_bin("deno", &[]) {
                Some(p) => {
                    c.argv = vec![
                        p.display().to_string(),
                        "jupyter".into(),
                        "--kernel".into(),
                        "--conn".into(),
                        conn.clone(),
                    ];
                    // Deno's kernel takes Jupyter's interrupt message, not a signal
                    c.signal_interrupt = false;
                }
                None => {
                    c = missing(
                        c,
                        "Deno is not installed: pick TypeScript with the kernel button to install it, or see https://deno.com.",
                        install,
                    )
                }
            },
            "node" => {
                let script = home.join("node/node_modules/tslab/bin/tslab");
                if script.is_file() {
                    // node by its bare name: flint finds it on the user's PATH (nvm, Homebrew)
                    c.argv = vec![
                        "node".into(),
                        script.display().to_string(),
                        "kernel".into(),
                        "--config-path".into(),
                        conn.clone(),
                    ];
                } else {
                    c = missing(
                        c,
                        "The Node.js kernel (tslab) is not installed: pick Node.js with the kernel button to install it (needs node and npm).",
                        install,
                    );
                }
            }
            "rust" => match find_bin("evcxr_jupyter", &[home.join("rust/bin")]) {
                Some(p) => {
                    c.argv = vec![p.display().to_string(), "--control_file".into(), conn.clone()];
                    // evcxr ends the running cell on Jupyter's interrupt message; a signal
                    // leaves it unable to run the next one
                    c.signal_interrupt = false;
                }
                None => {
                    c = missing(
                        c,
                        "The Rust kernel (evcxr) is not installed: pick Rust with the kernel button to install it (needs cargo; it compiles for a few minutes).",
                        install,
                    )
                }
            },
            "go" => match find_bin("gonb", &[home.join("go/bin")]) {
                Some(p) => {
                    c.argv = vec![p.display().to_string(), "--kernel".into(), conn.clone()];
                    // goimports and gopls are beside gonb; go itself is where the install's
                    // shell had it, else where it usually is
                    if let Some(dir) = p.parent() {
                        let rest = saved_go_path(&home).unwrap_or_else(|| {
                            let go = find_bin("go", &[PathBuf::from("/usr/local/go/bin")])
                                .and_then(|g| g.parent().map(|d| format!("{}:", d.display())))
                                .unwrap_or_default();
                            format!("{go}/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")
                        });
                        c.env
                            .push(("PATH".into(), format!("{}:{rest}", dir.display())));
                    }
                }
                None => {
                    c = missing(
                        c,
                        "The Go kernel (gonb) is not installed: pick Go with the kernel button to install it (needs go).",
                        install,
                    )
                }
            },
            // Mojo has no kernel flint can install: a kernelspec whose language is mojo (found
            // with the other kernelspecs) takes this row's place
            _ => {
                c.label = "Mojo".into();
                c = missing(
                    c,
                    "No Mojo kernel was found. Install Mojo and a Jupyter kernelspec for it in the project's environment (for example the mojokernel package: pip install mojokernel, then mojokernel install --sys-prefix), then pick Mojo again.",
                    None,
                );
                c.detail = "no kernelspec found".into();
            }
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("/a/b-c.d"), "/a/b-c.d");
        assert_eq!(sh_quote("/a b/it's"), "'/a b/it'\\''s'");
        assert_eq!(sh_quote(""), "''");
    }

    #[test]
    fn every_language_has_a_row() {
        let c = candidates();
        assert_eq!(c.len(), LANGS.len());
        for (c, l) in c.iter().zip(LANGS) {
            assert_eq!(c.spec_name, l.spec);
            assert_eq!(c.group, Group::Language);
            // startable, or it says why not
            assert!(c.problem.is_empty() != c.argv.is_empty(), "{}", l.key);
        }
    }

    #[test]
    #[cfg(unix)]
    fn install_lines() {
        let h = Path::new("/h/.flint/kernels");
        assert!(install_line("go", h).unwrap().contains("GOBIN=/h/.flint/kernels/go/bin"));
        assert!(install_line("rust", h).unwrap().contains("--root /h/.flint/kernels/rust"));
        assert!(install_line("mojo", h).is_none());
    }
}

/// Each language's real kernel, when it is on this computer: a cell runs and its result comes
/// back. `cargo test -- --ignored real_` (slow: evcxr compiles).
#[cfg(test)]
mod real {
    use super::*;
    use crate::kernel::{Kernel, LocalLauncher, Op, Sink};
    use flint_ext::notebook::{CellId, KernelState, NbId, Output, RunId, RunState};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct Rec {
        text: Mutex<String>,
        end: Mutex<Option<RunState>>,
        lang: Mutex<String>,
    }

    impl Sink for Rec {
        fn state(&self, _: NbId, _: CellId, _: RunId, state: RunState, _: Option<u64>) {
            if matches!(state, RunState::Done | RunState::Failed | RunState::Cancelled) {
                *self.end.lock().unwrap() = Some(state);
            }
        }
        fn output(&self, _: NbId, _: CellId, _: RunId, _: Op, out: Option<&Output>) {
            if let Some(o) = out {
                for i in &o.items {
                    if i.kind == "text" || i.kind == "ansi" {
                        let mut t = self.text.lock().unwrap();
                        t.push_str(&String::from_utf8_lossy(&i.data));
                        t.push('\n');
                    }
                }
            }
        }
        fn stream(&self, _: NbId, _: CellId, _: RunId, _: bool, text: &str) {
            self.text.lock().unwrap().push_str(text);
        }
        fn label(&self, _: NbId, _: KernelState, _: &str) {}
        fn lang(&self, _: NbId, lang: &str) {
            *self.lang.lock().unwrap() = lang.to_string();
        }
    }

    fn run(key: &str, code: &str, expect: &str) {
        let cand = candidates()
            .into_iter()
            .zip(LANGS)
            .find(|(_, l)| l.key == key)
            .map(|(c, _)| c)
            .unwrap();
        if !cand.problem.is_empty() {
            eprintln!("skipped {key}: {}", cand.problem);
            return;
        }
        let dir = std::env::temp_dir().join(format!("flint-jupyter-real-{key}"));
        std::fs::create_dir_all(&dir).unwrap();
        let rec = Arc::new(Rec::default());
        let k = Kernel::start(1, &cand, &dir, &dir, rec.clone(), &LocalLauncher)
            .unwrap_or_else(|e| panic!("{key} did not start: {e}"));
        k.execute(1, 1, code).unwrap();
        let until = Instant::now() + Duration::from_secs(300);
        while rec.end.lock().unwrap().is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let (end, text) = (*rec.end.lock().unwrap(), rec.text.lock().unwrap().clone());
        let info = k.language_info();
        k.shutdown(false);
        assert_eq!(end, Some(RunState::Done), "{key}: {text}");
        assert!(text.contains(expect), "{key}: {text:?} lacks {expect:?}");
        eprintln!("{key}: ok, language_info {info:?}");
    }

    /// A cell that never ends is interrupted, and the kernel runs the next one.
    fn interrupt(key: &str, forever: &str, next: &str, expect: &str) {
        let cand = candidates()
            .into_iter()
            .zip(LANGS)
            .find(|(_, l)| l.key == key)
            .map(|(c, _)| c)
            .unwrap();
        if !cand.problem.is_empty() {
            eprintln!("skipped {key}: {}", cand.problem);
            return;
        }
        let dir = std::env::temp_dir().join(format!("flint-jupyter-real-{key}"));
        std::fs::create_dir_all(&dir).unwrap();
        let rec = Arc::new(Rec::default());
        let k = Kernel::start(1, &cand, &dir, &dir, rec.clone(), &LocalLauncher)
            .unwrap_or_else(|e| panic!("{key} did not start: {e}"));
        k.execute(1, 1, forever).unwrap();
        std::thread::sleep(Duration::from_secs(3));
        assert!(rec.end.lock().unwrap().is_none(), "{key}: the endless cell ended");
        k.interrupt();
        let until = Instant::now() + Duration::from_secs(20);
        while rec.end.lock().unwrap().is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let end = rec.end.lock().unwrap().take();
        assert!(end.is_some(), "{key}: the interrupt did not end the cell");
        rec.text.lock().unwrap().clear();
        k.execute(2, 2, next).unwrap();
        let until = Instant::now() + Duration::from_secs(120);
        while rec.end.lock().unwrap().is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let text = rec.text.lock().unwrap().clone();
        k.shutdown(false);
        assert!(text.contains(expect), "{key} after the interrupt: {text:?}");
        eprintln!("{key}: interrupted ({end:?}) and ran again");
    }

    #[test]
    #[ignore]
    fn real_interrupt_deno() {
        interrupt("deno", "while (true) {}", "6 * 7", "42");
    }

    #[test]
    #[ignore]
    fn real_interrupt_rust() {
        interrupt("rust", "loop { std::thread::sleep(std::time::Duration::from_millis(50)); }", "6 * 7", "42");
    }

    #[test]
    #[ignore]
    fn real_interrupt_go() {
        interrupt("go", "import \"time\"\n\n%%\nfor { time.Sleep(50 * time.Millisecond) }", "import \"fmt\"\n\n%%\nfmt.Println(6 * 7)", "42");
    }

    #[test]
    #[ignore]
    fn real_deno() {
        run("deno", "const xs: number[] = [1, 2, 3];\nxs.reduce((a, b) => a + b) * 7", "42");
    }

    #[test]
    #[ignore]
    fn real_rust() {
        run("rust", "let xs = vec![1u32, 2, 3];\nxs.iter().sum::<u32>() * 7", "42");
    }

    #[test]
    #[ignore]
    fn real_go() {
        run("go", "import \"fmt\"\n\n%%\nfmt.Println(6 * 7)", "42");
    }

    #[test]
    #[ignore]
    fn real_node() {
        run("node", "const xs: number[] = [1, 2, 3];\nxs.reduce((a, b) => a + b) * 7", "42");
    }
}
