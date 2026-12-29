//! flint's jupyter extension: opens and saves .ipynb notebooks and runs their cells in Jupyter
//! kernels (ipykernel in the project's Python environment, or an installed kernelspec).

mod html;
mod ipynb;
mod kernel;
mod langs;
mod side;
mod zmtp;

use kernel::{Candidate, Group, Kernel, Launcher, LocalLauncher, Op, Proc, Sink};
use flint_ext::quick::{self, QuickEvent};
use flint_ext::views::{RetainedEvent, ViewOpen};
use flint_ext::View;
use flint_ext::tasks::Reveal;
use flint_ext::{parse_terminal_event, Program, Term, TerminalEvent, TerminalSpec};
use flint_ext::notebook::{
    CellId, Command, ExecId, ExecSignal, KernelState, NbId, NbOpen, NbRun, NbSave, Notebook,
    Output, OutputOp, RunId, RunState,
};
use flint_ext::{
    CompleteRequest, CompletionItem, CompletionList, Doc, Ext, Feature, Handler, Kind, Pos, Range,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

struct ExtSink(Ext, SideRef);

type SideRef = Arc<Mutex<side::Side>>;

impl Sink for ExtSink {
    fn state(&self, nb: NbId, cell: CellId, run: RunId, state: RunState, count: Option<u64>) {
        if matches!(state, RunState::Done | RunState::Failed) {
            // the variables may have changed
            self.1.lock().unwrap().vars_dirty.insert(nb);
        }
        let _ = self.0.nb_state(nb, cell, run, state, count);
    }
    fn output(&self, nb: NbId, cell: CellId, run: RunId, op: Op, out: Option<&Output>) {
        let op = match &op {
            Op::Append => OutputOp::Append,
            Op::ReplaceId(id) => OutputOp::ReplaceId(id),
            Op::Clear => OutputOp::Clear,
            Op::ClearWait => OutputOp::ClearWait,
        };
        let _ = self.0.nb_output(nb, cell, run, op, out);
    }
    fn stream(&self, nb: NbId, cell: CellId, run: RunId, stderr: bool, text: &str) {
        let _ = self.0.nb_stream(nb, cell, run, stderr, text.as_bytes());
    }
    fn label(&self, nb: NbId, state: KernelState, label: &str) {
        {
            let mut side = self.1.lock().unwrap();
            let since = match side.kernel.get(&nb) {
                Some((_, old, since)) if *old == state => *since,
                _ => std::time::Instant::now(),
            };
            side.kernel.insert(nb, (label.to_string(), state, since));
            side.dirty = true;
        }
        let _ = self.0.nb_kernel_label(nb, state, label);
    }
    fn lang(&self, nb: NbId, lang: &str) {
        // nb-lang (flint 0.0.5): an older flint answers unknown and the cells keep their colors
        let word: String = lang
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || "_.+#-".contains(c) { c } else { '_' })
            .collect();
        if !word.is_empty() {
            let _ = self.0.request(&format!("nb-lang {nb} {word}"), None);
        }
    }
}

/// Kernels run as the user, started by flint (nb-exec): DECISIONS 1. A flint without nb-exec
/// (`unknown`) gets kernels the extension starts itself, inside its sandbox.
struct ExecLauncher {
    ext: Ext,
    state: PathBuf,
    /// EXEC -> exit status (None: flint ended it), filled by nb-exec-exit
    exits: Arc<Mutex<HashMap<ExecId, Option<i32>>>>,
}

struct ExecProc {
    ext: Ext,
    exec: ExecId,
    log: PathBuf,
    exits: Arc<Mutex<HashMap<ExecId, Option<i32>>>>,
}

impl Launcher for ExecLauncher {
    fn launch(
        &self,
        nb: NbId,
        argv: &[String],
        cwd: &Path,
        env: &[(String, String)],
        log: &Path,
    ) -> Result<Box<dyn Proc>, String> {
        let cmd = Command {
            program: argv[0].clone(),
            dir: cwd.display().to_string(),
            args: argv[1..].to_vec(),
            env: env.iter().map(|(k, v)| format!("{k}={v}")).collect(),
        };
        match self.ext.nb_exec(nb, &cmd) {
            Ok(exec) => Ok(Box::new(ExecProc {
                ext: self.ext.clone(),
                exec,
                log: self.state.join(format!("kernel-{exec}.log")),
                exits: self.exits.clone(),
            })),
            // an older flint, or a remote window (the extension runs on the host there)
            Err(e) if e.code == "unknown" || e.text.contains("remote window") => {
                LocalLauncher.launch(nb, argv, cwd, env, log)
            }
            Err(e) if e.code == "needs" => Err(format!(
                "this extension may not start {} as a kernel ([needs] kernels in its manifest)",
                argv[0]
            )),
            Err(e) => Err(e.text),
        }
    }
}

impl Proc for ExecProc {
    fn exited(&self) -> bool {
        self.exits.lock().unwrap().contains_key(&self.exec)
    }
    fn interrupt(&self) -> bool {
        self.ext
            .nb_exec_signal(self.exec, ExecSignal::Interrupt)
            .is_ok()
    }
    fn kill(&self) {
        let _ = self.ext.nb_exec_signal(self.exec, ExecSignal::Kill);
    }
    fn log(&self) -> PathBuf {
        self.log.clone()
    }
}

enum Ks {
    None,
    Starting,
    Ready(Arc<Kernel>),
}

/// A notebook flint has open.
struct Nb {
    path: PathBuf,
    /// metadata.kernelspec's name and display_name when the file has them
    spec_name: Option<String>,
    spec_label: Option<String>,
    /// the file's language (kernelspec.language, else language_info.name)
    spec_lang: Option<String>,
    choice: Option<Candidate>,
    /// the user picked the kernel: its kernelspec goes in the file
    picked: bool,
    kernel: Ks,
    queue: Vec<NbRun>,
    /// language_info of the last kernel that ran, for the file
    lang_info: Option<Value>,
}

impl Nb {
    fn new(path: PathBuf) -> Nb {
        Nb {
            path,
            spec_name: None,
            spec_label: None,
            spec_lang: None,
            choice: None,
            picked: false,
            kernel: Ks::None,
            queue: Vec::new(),
            lang_info: None,
        }
    }
}

type Nbs = Arc<Mutex<HashMap<NbId, Nb>>>;

/// An open kernel pick list: its notebook and the kernels it shows, by item id.
type Picks = Arc<Mutex<HashMap<u64, (PickFor, Vec<Candidate>)>>>;

/// What an open pick list is for.
#[derive(Clone, Copy)]
enum PickFor {
    /// The kernel of an open notebook.
    Kernel(NbId),
    /// The language of a notebook about to be made.
    New,
}

/// Notebooks about to open with the kernel their maker picked, by path.
type Pending = Arc<Mutex<HashMap<PathBuf, Candidate>>>;
/// A kernel install running in a terminal tab: the notebook that asked and what it picked.
type Installs = Arc<Mutex<HashMap<Term, (Option<NbId>, Candidate)>>>;

#[derive(Clone)]
struct Ctx {
    nbs: Nbs,
    sink: Arc<dyn Sink>,
    launcher: Arc<dyn Launcher>,
    project: Option<PathBuf>,
    state: PathBuf,
    picks: Picks,
    installs: Installs,
    pending: Pending,
    side: SideRef,
}

struct App {
    nbs: Nbs,
    /// the notebook each cell document it heard of belongs to (feature notebooks, `0 cell`)
    cells: HashMap<Doc, NbId>,
    project: Option<PathBuf>,
    state: PathBuf,
    sink: Option<Arc<dyn Sink>>,
    launcher: Option<Arc<dyn Launcher>>,
    exits: Arc<Mutex<HashMap<ExecId, Option<i32>>>>,
    /// the Notebook view's thread runs
    ticking: bool,
    picks: Picks,
    installs: Installs,
    pending: Pending,
    side: SideRef,
}

const NO_KERNEL: &str = "No kernel was found for this notebook. For Python, make an environment in \
the project and install ipykernel in it:\n    python3 -m venv .venv\n    .venv/bin/python -m pip install ipykernel\n\
then run the cell again. For TypeScript, Node.js, Rust, Go or Mojo, pick the language with the \
kernel button.";

impl Ctx {
    fn dir_of(&self, nb: NbId) -> PathBuf {
        let nbs = self.nbs.lock().unwrap();
        nbs.get(&nb)
            .and_then(|n| n.path.parent().map(Path::to_path_buf))
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| self.project.clone())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn fail_runs(&self, nb: NbId, runs: &[NbRun], why: &str) {
        for r in runs {
            self.sink.output(
                nb,
                r.cell,
                r.run,
                Op::Append,
                Some(&kernel::message_output(why)),
            );
            self.sink.state(nb, r.cell, r.run, RunState::Failed, None);
        }
    }

    /// Starts the notebook's kernel (its choice, else the default one) and runs what queued
    /// meanwhile. Called on a thread of its own with the notebook marked Starting.
    fn start(&self, nb: NbId) {
        let dir = self.dir_of(nb);
        let (choice, spec_name, spec_lang) = {
            let nbs = self.nbs.lock().unwrap();
            let Some(n) = nbs.get(&nb) else { return };
            (n.choice.clone(), n.spec_name.clone(), n.spec_lang.clone())
        };
        let choice = choice.or_else(|| {
            kernel::default_choice(
                &kernel::discover(&dir, self.project.as_deref()),
                spec_name.as_deref(),
                spec_lang.as_deref(),
            )
        });
        let Some(cand) = choice else {
            let runs = self.stop_starting(nb);
            self.sink.label(nb, KernelState::Dead, "No kernel");
            self.fail_runs(nb, &runs, NO_KERNEL);
            return;
        };
        self.sink.label(nb, KernelState::Starting, &cand.label);
        match Kernel::start(
            nb,
            &cand,
            &dir,
            &self.state,
            self.sink.clone(),
            self.launcher.as_ref(),
        ) {
            Ok(k) => {
                let mut nbs = self.nbs.lock().unwrap();
                let Some(n) = nbs.get_mut(&nb) else {
                    drop(nbs);
                    k.shutdown(false);
                    return;
                };
                n.choice = Some(cand.clone());
                n.lang_info = k.language_info();
                // the cells take the kernel's language (its own word for it, else the spec's)
                let lang = n
                    .lang_info
                    .as_ref()
                    .and_then(|l| l.get("name"))
                    .and_then(|v| v.as_str())
                    .filter(|l| !l.is_empty())
                    .unwrap_or(&cand.language)
                    .to_string();
                self.sink.lang(nb, &lang);
                let queue = std::mem::take(&mut n.queue);
                n.kernel = Ks::Ready(k.clone());
                let mut failed = Vec::new();
                for r in queue {
                    if let Err(e) = k.execute(r.cell, r.run, &String::from_utf8_lossy(&r.source)) {
                        failed.push((r, e));
                    }
                }
                drop(nbs);
                if !k.busy() {
                    self.sink.label(nb, KernelState::Idle, &k.label());
                }
                for (r, e) in failed {
                    self.fail_runs(
                        nb,
                        &[r],
                        &format!("The cell could not be sent to the kernel: {e}"),
                    );
                }
            }
            Err(e) => {
                let runs = self.stop_starting(nb);
                self.sink
                    .label(nb, KernelState::Dead, &format!("{} (failed)", cand.label));
                self.fail_runs(
                    nb,
                    &runs,
                    &format!("The kernel {} did not start: {e}", cand.label),
                );
            }
        }
    }

    /// The runs waiting for a kernel that is not coming.
    fn stop_starting(&self, nb: NbId) -> Vec<NbRun> {
        let mut nbs = self.nbs.lock().unwrap();
        match nbs.get_mut(&nb) {
            Some(n) => {
                n.kernel = Ks::None;
                std::mem::take(&mut n.queue)
            }
            None => Vec::new(),
        }
    }

    /// Stops the notebook's kernel (its runs are cancelled) and starts it again, or the kernel
    /// the user picked.
    fn restart(&self, nb: NbId) {
        let old = {
            let mut nbs = self.nbs.lock().unwrap();
            let Some(n) = nbs.get_mut(&nb) else { return };
            match std::mem::replace(&mut n.kernel, Ks::Starting) {
                Ks::Ready(k) => Some(k),
                Ks::Starting => {
                    // a start already under way runs what queues
                    return;
                }
                Ks::None => None,
            }
        };
        if let Some(k) = old {
            k.shutdown(true);
            for (cell, run) in k.take_runs() {
                self.sink.state(nb, cell, run, RunState::Cancelled, None);
            }
        }
        self.start(nb);
    }
}

impl Ctx {
    fn name_of(&self, nb: NbId) -> String {
        self.nbs
            .lock()
            .unwrap()
            .get(&nb)
            .and_then(|n| n.path.file_name().map(|f| f.to_string_lossy().into_owned()))
            .unwrap_or_default()
    }

    /// The kernel button was clicked: the kernels in sections (the project's Pythons, the
    /// languages, other kernelspecs), as a quick pick, or a plain list in an older flint.
    fn pick(&self, ext: &Ext, what: PickFor) {
        let (cands, current, title, hint) = match what {
            PickFor::Kernel(nb) => {
                // (each lock in a statement of its own: a guard lives to its statement's end)
                let current = self
                    .nbs
                    .lock()
                    .unwrap()
                    .get(&nb)
                    .and_then(|n| n.choice.as_ref().map(|c| c.argv.clone()));
                let name = self.name_of(nb);
                (
                    kernel::discover(&self.dir_of(nb), self.project.as_deref()),
                    current,
                    format!("Kernel for {name}"),
                    "Pick the kernel that runs this notebook's cells",
                )
            }
            PickFor::New => {
                let dir = self.project.clone().unwrap_or_else(|| PathBuf::from("."));
                (
                    kernel::discover(&dir, self.project.as_deref()),
                    None,
                    "New notebook".to_string(),
                    "Pick the language its cells run in",
                )
            }
        };
        let mut items = Vec::new();
        let mut plain = Vec::new();
        for (group, head) in [
            (Group::Project, "Python"),
            (Group::Language, "Languages"),
            (Group::Other, "Other kernels on this computer"),
        ] {
            let mut first = true;
            for (i, c) in cands.iter().enumerate().filter(|(_, c)| c.group == group) {
                if std::mem::take(&mut first) {
                    items.push(quick::Item::separator(head));
                }
                let mut desc = c.detail.clone();
                if current.as_ref() == Some(&c.argv) {
                    desc.push_str(" \u{b7} current");
                } else if !c.problem.is_empty() {
                    desc.push_str(if c.install.is_some() {
                        " \u{b7} Enter installs it"
                    } else {
                        " \u{b7} Enter says how"
                    });
                }
                items.push(quick::Item::new(i.to_string(), &c.name).desc(&desc));
                plain.push((i, format!("{} \u{b7} {desc}", c.name)));
            }
        }
        let step = quick::Step::pick(&title)
            .placeholder(hint)
            .items(&items);
        match ext.quick(&step) {
            Ok(q) => {
                self.picks.lock().unwrap().insert(q, (what, cands));
            }
            Err(_) => {
                let refs: Vec<&str> = plain.iter().map(|(_, s)| s.as_str()).collect();
                if let Ok(Some(i)) = ext.choose(&title, &refs) {
                    if let Some(c) = plain.get(i).and_then(|(ci, _)| cands.get(*ci)) {
                        self.picked(ext, what, c.clone());
                    }
                }
            }
        }
    }

    fn picked(&self, ext: &Ext, what: PickFor, cand: Candidate) {
        match what {
            PickFor::Kernel(nb) => self.choose(ext, nb, cand),
            PickFor::New => self.new_notebook(ext, cand),
        }
    }

    /// A new notebook in the picked language: asks its name and opens it (the file is written
    /// by its first save).
    fn new_notebook(&self, ext: &Ext, cand: Candidate) {
        let Some(dir) = self.project.clone() else {
            let _ = ext.toast("Open a project folder first: the notebook is made in it.");
            return;
        };
        let Ok(Some(name)) = ext.ask(&format!(
            "Name of the new {} notebook (in {})",
            cand.name,
            dir.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        )) else {
            return;
        };
        let name = name.trim().trim_start_matches('/');
        if name.is_empty() || name.split('/').any(|p| p == "..") {
            return;
        }
        let mut path = dir.join(name);
        if path.extension().and_then(|e| e.to_str()) != Some("ipynb") {
            path.set_file_name(format!(
                "{}.ipynb",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
        if path.exists() {
            let _ = ext.toast(&format!("{} is already there: opening it.", path.display()));
        } else {
            // an empty notebook that names its kernel, as Jupyter writes one
            let nb = serde_json::json!({
                "cells": [{"cell_type": "code", "execution_count": null,
                           "id": format!("{:08x}", kernel::random_u64() as u32),
                           "metadata": {}, "outputs": [], "source": []}],
                "metadata": {"kernelspec": {"display_name": cand.display_name,
                                            "language": cand.language, "name": cand.spec_name},
                             "language_info": {"name": cand.language}},
                "nbformat": 4, "nbformat_minor": 5
            });
            let text = serde_json::to_string_pretty(&nb).unwrap_or_default() + "\n";
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(e) = std::fs::write(&path, text) {
                let _ = ext.toast(&format!("{} could not be written: {e}", path.display()));
                return;
            }
            self.pending.lock().unwrap().insert(path.clone(), cand);
        }
        if let Err(e) = ext.open(&path.display().to_string(), Pos::new(1, 1)) {
            self.pending.lock().unwrap().remove(&path);
            let _ = ext.toast(&format!("The notebook could not be opened: {}", e.text));
        }
    }

    /// The user picked a kernel: start it, or install it first, or say what is missing.
    fn choose(&self, ext: &Ext, nb: NbId, cand: Candidate) {
        if cand.problem.is_empty() {
            {
                let mut nbs = self.nbs.lock().unwrap();
                let Some(n) = nbs.get_mut(&nb) else { return };
                n.choice = Some(cand.clone());
                n.picked = true;
            }
            self.sink.lang(nb, &cand.language);
            self.restart(nb);
            return;
        }
        self.install(ext, Some(nb), cand);
    }

    /// Installs a missing kernel in a terminal tab (for a notebook that then takes it, or from
    /// the Notebook view), or says what is missing when flint cannot install it.
    fn install(&self, ext: &Ext, nb: Option<NbId>, cand: Candidate) {
        let Some(line) = cand.install.clone() else {
            let _ = ext.toast(&cand.problem);
            return;
        };
        let spec = TerminalSpec {
            label: format!("Install {} kernel", cand.name),
            detail: line.clone(),
            program: Program::shell(&line),
            reveal: Some(Reveal::Show),
            output: false,
        };
        match ext.open_terminal(&spec) {
            Ok(term) => {
                self.installs.lock().unwrap().insert(term, (nb, cand));
            }
            Err(e) if e.code == "cancelled" => {}
            Err(e) => {
                let _ = ext.toast(&format!(
                    "{} Run this in a terminal, then pick the kernel again: {line} ({})",
                    cand.problem, e.text
                ));
            }
        }
    }

    /// An install's terminal ended: with success the notebook takes the kernel it asked for.
    fn installed(&self, ext: &Ext, term: Term, code: Option<i64>) {
        let Some((nb, want)) = self.installs.lock().unwrap().remove(&term) else {
            return;
        };
        if code != Some(0) {
            let _ = ext.toast(&format!(
                "The {} kernel was not installed: see the terminal tab.",
                want.name
            ));
            return;
        }
        {
            let mut side = self.side.lock().unwrap();
            side.cands_stale = true;
        }
        let Some(nb) = nb.filter(|nb| self.nbs.lock().unwrap().contains_key(nb)) else {
            let _ = ext.toast(&format!("The {} kernel is installed.", want.name));
            return;
        };
        let cands = kernel::discover(&self.dir_of(nb), self.project.as_deref());
        let found = cands.into_iter().find(|c| {
            c.problem.is_empty()
                && c.group == want.group
                && c.spec_name == want.spec_name
                && (want.group != Group::Project || c.argv == want.argv)
        });
        match found {
            Some(c) => self.choose(ext, nb, c),
            None => {
                let _ = ext.toast(&format!(
                    "The install finished, but the {} kernel was not found. Pick it again with the kernel button.",
                    want.name
                ));
            }
        }
    }
}

impl Ctx {
    fn interrupt(&self, nb: NbId) {
        let mut nbs = self.nbs.lock().unwrap();
        let Some(n) = nbs.get_mut(&nb) else { return };
        match &n.kernel {
            Ks::Ready(k) => k.interrupt(),
            Ks::Starting => {
                let runs = std::mem::take(&mut n.queue);
                drop(nbs);
                for r in runs {
                    self.sink.state(nb, r.cell, r.run, RunState::Cancelled, None);
                }
            }
            Ks::None => {}
        }
    }

    /// The Notebook view's thread: looks for kernels when asked, asks Python kernels for their
    /// variables after a run, and draws the view when what it shows changed.
    fn tick(&self, ext: &Ext) {
        let mut beat = 0u32;
        loop {
            thread::sleep(std::time::Duration::from_millis(300));
            beat += 1;
            let (stale, vars, view) = {
                let mut side = self.side.lock().unwrap();
                (
                    std::mem::take(&mut side.cands_stale),
                    std::mem::take(&mut side.vars_dirty),
                    side.view,
                )
            };
            if stale {
                let dir = self.project.clone().unwrap_or_else(|| PathBuf::from("."));
                let cands = side::order(kernel::discover(&dir, self.project.as_deref()));
                let mut side = self.side.lock().unwrap();
                side.cands = cands;
                side.dirty = true;
            }
            for nb in vars {
                let k = match self.nbs.lock().unwrap().get(&nb).map(|n| &n.kernel) {
                    Some(Ks::Ready(k)) => k.clone(),
                    _ => continue,
                };
                if !k.language().eq_ignore_ascii_case("python") {
                    continue;
                }
                if k.busy() {
                    self.side.lock().unwrap().vars_dirty.insert(nb);
                    continue;
                }
                if let Some(text) = k.eval(side::PY_VARS) {
                    let mut side = self.side.lock().unwrap();
                    side.vars.insert(nb, side::parse_vars(&text));
                    side.dirty = true;
                }
            }
            let Some(view) = view else { continue };
            // the kernel rows' "up 3 min" moves on by itself
            let draw = {
                let mut side = self.side.lock().unwrap();
                side.visible && (std::mem::take(&mut side.dirty) || beat % 100 == 0)
            };
            if draw {
                self.draw(ext, view);
            }
        }
    }

    fn draw(&self, ext: &Ext, view: View) {
        // the open notebooks, each with its Markdown cells' headings
        let mut open: Vec<(NbId, String, bool)> = self
            .nbs
            .lock()
            .unwrap()
            .iter()
            .map(|(id, n)| {
                let python = match &n.kernel {
                    Ks::Ready(k) => k.language().eq_ignore_ascii_case("python"),
                    _ => false,
                };
                (
                    *id,
                    n.path
                        .file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    python,
                )
            })
            .collect();
        open.sort();
        let mut rows = Vec::new();
        for (nb, name, has_vars) in open {
            let docs: Vec<(Doc, CellId)> = {
                let side = self.side.lock().unwrap();
                side.cells
                    .get(&nb)
                    .map(|ds| {
                        ds.iter()
                            .filter(|d| {
                                side.langs
                                    .get(d)
                                    .is_some_and(|l| l.eq_ignore_ascii_case("markdown"))
                            })
                            .filter_map(|d| side.ids.get(d).map(|(_, c)| (*d, *c)))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let mut heads = Vec::new();
            for (doc, cell) in docs {
                if let Ok((text, _)) = ext.text(doc) {
                    for (level, title) in side::headings(&String::from_utf8_lossy(&text)) {
                        heads.push((cell, level, title));
                    }
                }
            }
            rows.push(side::NbRow {
                nb,
                name,
                heads,
                has_vars,
            });
        }
        let patch = side::build(&mut self.side.lock().unwrap(), &rows);
        if ext.patch(view, &patch).is_err() {
            // drawn again whole the next time something changes
            let mut side = self.side.lock().unwrap();
            side.actions = false;
            side.dirty = true;
        }
    }

    /// The user did something in the Notebook view.
    fn view_event(&self, ext: &Ext, ev: &RetainedEvent) {
        let (key, id) = match ev {
            RetainedEvent::Visible(on) => {
                let mut side = self.side.lock().unwrap();
                side.visible = *on;
                side.dirty = true;
                return;
            }
            RetainedEvent::Activate { id, .. } => ("", id),
            RetainedEvent::Action { key, id, .. } => (key.as_str(), id),
            _ => return,
        };
        match (key, side::target(id)) {
            ("new", _) => self.pick(ext, PickFor::New),
            ("refresh", _) => {
                let mut side = self.side.lock().unwrap();
                side.cands_stale = true;
            }
            ("", side::Target::Heading(nb, cell)) => {
                // nb-reveal (flint 0.0.5): selects the cell and shows it
                let _ = ext.request(&format!("nb-reveal {nb} {cell}"), None);
            }
            ("interrupt", side::Target::Notebook(nb)) => self.interrupt(nb),
            ("restart", side::Target::Notebook(nb)) => self.restart(nb),
            ("change", side::Target::Notebook(nb)) => self.pick(ext, PickFor::Kernel(nb)),
            ("" | "install", side::Target::Kernel(i)) => {
                let cand = self.side.lock().unwrap().cands.get(i).cloned();
                match cand {
                    Some(c) if !c.problem.is_empty() => self.install(ext, None, c),
                    Some(c) if key.is_empty() => {
                        let _ = ext.toast(&format!(
                            "{} is ready: pick it with a notebook's kernel button, or make one with New Notebook.",
                            c.label
                        ));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl App {
    fn ctx(&mut self, ext: &Ext) -> Ctx {
        let sink = self
            .sink
            .get_or_insert_with(|| Arc::new(ExtSink(ext.clone(), self.side.clone())))
            .clone();
        let (exits, state) = (self.exits.clone(), self.state.clone());
        let launcher = self
            .launcher
            .get_or_insert_with(|| {
                Arc::new(ExecLauncher {
                    ext: ext.clone(),
                    state,
                    exits,
                })
            })
            .clone();
        Ctx {
            nbs: self.nbs.clone(),
            sink,
            launcher,
            project: self.project.clone(),
            state: self.state.clone(),
            picks: self.picks.clone(),
            installs: self.installs.clone(),
            pending: self.pending.clone(),
            side: self.side.clone(),
        }
    }
}

impl Handler for App {
    fn ready(&mut self, _ext: &Ext, project: Option<&str>) {
        self.project = project.map(PathBuf::from);
    }

    fn nb_open(&mut self, ext: &Ext, req: &NbOpen) -> Result<Notebook, String> {
        let mut nb = ipynb::read(&req.data)?;
        let meta: Value = serde_json::from_slice(&nb.meta).unwrap_or(Value::Null);
        // a notebook made by New Notebook: one empty cell in its language, and its kernel
        let made = self.pending.lock().unwrap().remove(Path::new(&req.path));
        if let (Some(c), true) = (&made, nb.cells.is_empty()) {
            nb.cells
                .push(flint_ext::notebook::Cell::code(&c.language.replace(' ', "_"), b""));
        }
        let spec = meta.get("metadata").and_then(|m| m.get("kernelspec"));
        let mut n = Nb::new(PathBuf::from(&req.path));
        n.spec_name = spec
            .and_then(|s| s.get("name"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        n.spec_label = spec
            .and_then(|s| s.get("display_name"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        n.spec_lang = spec
            .and_then(|s| s.get("language"))
            .or_else(|| {
                meta.get("metadata")
                    .and_then(|m| m.get("language_info"))
                    .and_then(|l| l.get("name"))
            })
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let mut label = n.spec_label.clone().unwrap_or_else(|| "Python".to_string());
        if let Some(c) = &made {
            n.spec_name = Some(c.spec_name.clone());
            n.spec_lang = Some(c.language.clone());
            label = c.label.clone();
            if c.problem.is_empty() {
                n.choice = Some(c.clone());
                n.picked = true;
            }
        }
        let ctx = self.ctx(ext);
        let id = req.nb;
        let mut nbs = self.nbs.lock().unwrap();
        match nbs.get_mut(&id) {
            // opened again (a reload): the kernel stays
            Some(old) => {
                old.path = n.path;
                old.spec_name = n.spec_name;
                old.spec_label = n.spec_label;
                old.spec_lang = n.spec_lang;
            }
            None => {
                nbs.insert(id, n);
                let ext = ext.clone();
                thread::spawn(move || {
                    ctx.sink.label(id, KernelState::None, &label);
                    // a language whose kernel is not here yet: its install starts now
                    if let Some(c) = made.filter(|c| !c.problem.is_empty()) {
                        ctx.choose(&ext, id, c);
                    }
                });
            }
        }
        Ok(nb)
    }

    fn nb_save(&mut self, _ext: &Ext, req: &NbSave) -> Result<Vec<u8>, String> {
        let mut nbs = self.nbs.lock().unwrap();
        let mut patch: Vec<(&str, Value)> = Vec::new();
        if let Some(n) = nbs.get_mut(&req.nb) {
            n.path = PathBuf::from(&req.path);
            if let Some(li) = &n.lang_info {
                patch.push(("language_info", li.clone()));
            }
            if let (Some(c), true) = (&n.choice, n.picked || n.spec_name.is_none()) {
                if matches!(n.kernel, Ks::Ready(_)) || n.picked {
                    patch.push((
                        "kernelspec",
                        serde_json::json!({"display_name": c.display_name, "language": c.language, "name": c.spec_name}),
                    ));
                }
            }
        }
        ipynb::write(&req.notebook, &patch)
    }

    fn nb_run(&mut self, ext: &Ext, run: &NbRun) {
        let ctx = self.ctx(ext);
        ctx.sink
            .state(run.nb, run.cell, run.run, RunState::Queued, None);
        let mut nbs = self.nbs.lock().unwrap();
        let n = nbs.entry(run.nb).or_insert_with(|| Nb::new(PathBuf::new()));
        match &n.kernel {
            Ks::Ready(k) => {
                let k = k.clone();
                if let Err(e) = k.execute(run.cell, run.run, &String::from_utf8_lossy(&run.source))
                {
                    drop(nbs);
                    ctx.fail_runs(
                        run.nb,
                        std::slice::from_ref(run),
                        &format!("The cell could not be sent to the kernel: {e}"),
                    );
                }
            }
            Ks::Starting => n.queue.push(run.clone()),
            Ks::None => {
                n.queue.push(run.clone());
                n.kernel = Ks::Starting;
                let id = run.nb;
                thread::spawn(move || ctx.start(id));
            }
        }
    }

    fn nb_interrupt(&mut self, ext: &Ext, nb: NbId) {
        self.ctx(ext).interrupt(nb);
    }

    fn view_open(&mut self, ext: &Ext, open: &ViewOpen) {
        if open.name != "notebook" {
            return;
        }
        {
            let mut side = self.side.lock().unwrap();
            side.view = Some(open.view);
            side.actions = false;
            side.dirty = true;
        }
        if !std::mem::replace(&mut self.ticking, true) {
            let ctx = self.ctx(ext);
            let ext = ext.clone();
            thread::spawn(move || ctx.tick(&ext));
        }
    }

    fn view_event(&mut self, ext: &Ext, view: View, ev: &RetainedEvent) {
        if self.side.lock().unwrap().view != Some(view) {
            return;
        }
        let ctx = self.ctx(ext);
        let (ext, ev) = (ext.clone(), ev.clone());
        thread::spawn(move || ctx.view_event(&ext, &ev));
    }

    fn nb_restart(&mut self, ext: &Ext, nb: NbId) {
        let ctx = self.ctx(ext);
        thread::spawn(move || ctx.restart(nb));
    }

    fn nb_kernel(&mut self, ext: &Ext, nb: NbId) {
        let ctx = self.ctx(ext);
        let ext = ext.clone();
        thread::spawn(move || ctx.pick(&ext, PickFor::Kernel(nb)));
    }

    fn command(&mut self, ext: &Ext, name: &str, _doc: Doc) {
        let ctx = self.ctx(ext);
        let ext = ext.clone();
        match name {
            "new_notebook" => {
                thread::spawn(move || ctx.pick(&ext, PickFor::New));
            }
            "kernels" => {
                let _ = ext.vshow("notebook", true);
                if let Some(view) = ctx.side.lock().unwrap().view {
                    let _ = ext.vreveal(view, b"K", &["expand", "select"]);
                }
            }
            _ => {}
        }
    }

    fn quick_event(&mut self, ext: &Ext, q: u64, ev: QuickEvent) {
        match ev {
            QuickEvent::Accept { ids, .. } => {
                let Some((what, cands)) = self.picks.lock().unwrap().remove(&q) else {
                    return;
                };
                let _ = ext.quick_close(q);
                let cand = ids
                    .first()
                    .and_then(|id| std::str::from_utf8(id).ok())
                    .and_then(|id| id.parse::<usize>().ok())
                    .and_then(|i| cands.get(i).cloned());
                if let Some(cand) = cand {
                    let ctx = self.ctx(ext);
                    let ext = ext.clone();
                    thread::spawn(move || ctx.picked(&ext, what, cand));
                }
            }
            QuickEvent::Hide => {
                self.picks.lock().unwrap().remove(&q);
            }
            _ => {}
        }
    }

    fn event(&mut self, ext: &Ext, ev: &flint_ext::Event) {
        let doc = || ev.fields.first().and_then(|d| d.parse::<Doc>().ok());
        match ev.name.as_str() {
            // a cell (or a file): its language, for the outline's Markdown cells
            "opened" => {
                if let (Some(d), Some(lang)) = (doc(), ev.fields.get(2)) {
                    self.side.lock().unwrap().langs.insert(d, lang.clone());
                }
            }
            "closed" => {
                if let Some(d) = doc() {
                    let mut side = self.side.lock().unwrap();
                    side.langs.remove(&d);
                    side.ids.remove(&d);
                }
            }
            "changed" | "edits" => {
                if let Some(d) = doc() {
                    let mut side = self.side.lock().unwrap();
                    if side.ids.contains_key(&d) {
                        side.dirty = true;
                    }
                }
            }
            _ => {}
        }
        match parse_terminal_event(ev) {
            Some(TerminalEvent::Ended { term, code, .. }) => {
                if self.installs.lock().unwrap().contains_key(&term) {
                    let ctx = self.ctx(ext);
                    let ext = ext.clone();
                    thread::spawn(move || ctx.installed(&ext, term, code));
                }
            }
            Some(TerminalEvent::Closed { term }) => {
                self.installs.lock().unwrap().remove(&term);
            }
            _ => {}
        }
    }

    fn nb_exec_exit(&mut self, _ext: &Ext, exec: ExecId, code: Option<i32>) {
        self.exits.lock().unwrap().insert(exec, code);
    }

    fn nb_cell(&mut self, _ext: &Ext, doc: Doc, nb: NbId, cell: CellId, _index: usize) {
        self.cells.insert(doc, nb);
        self.side.lock().unwrap().ids.insert(doc, (nb, cell));
    }

    fn nb_cells(&mut self, _ext: &Ext, nb: NbId, docs: &[Doc]) {
        self.cells.retain(|_, n| *n != nb);
        for d in docs {
            self.cells.insert(*d, nb);
        }
        let mut side = self.side.lock().unwrap();
        side.cells.insert(nb, docs.to_vec());
        side.dirty = true;
    }

    /// Completion in a cell, from its notebook's kernel (complete_request); none elsewhere.
    fn complete(&mut self, ext: &Ext, req: &CompleteRequest) -> CompletionList {
        let Some(nb) = self.cells.get(&req.doc).copied() else {
            return CompletionList::default();
        };
        let kernel = match self.nbs.lock().unwrap().get(&nb).map(|n| &n.kernel) {
            Some(Ks::Ready(k)) => k.clone(),
            _ => return CompletionList::default(),
        };
        let Ok((text, _)) = ext.text(req.doc) else {
            return CompletionList::default();
        };
        let text = String::from_utf8_lossy(&text).into_owned();
        let Some(at) = byte_at(&text, req.at) else {
            return CompletionList::default();
        };
        let cursor = text[..at].chars().count();
        let Some(reply) = kernel.complete(&text, cursor) else {
            return CompletionList::default();
        };
        let chars = |key: &str| reply.get(key).and_then(|v| v.as_u64()).map(|n| n as usize);
        let (Some(start), Some(end)) = (chars("cursor_start"), chars("cursor_end")) else {
            return CompletionList::default();
        };
        let range = Range::new(
            pos_of(&text, char_byte(&text, start)),
            pos_of(&text, char_byte(&text, end)),
        );
        let items = reply
            .get("matches")
            .and_then(|m| m.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|m| m.as_str())
                    .take(500)
                    .map(|m| CompletionItem::new(range, Kind::Text, m))
                    .collect()
            })
            .unwrap_or_default();
        CompletionList::new(items)
    }

    fn nb_closed(&mut self, _ext: &Ext, nb: NbId) {
        {
            let mut side = self.side.lock().unwrap();
            side.cells.remove(&nb);
            side.kernel.remove(&nb);
            side.vars.remove(&nb);
            side.dirty = true;
        }
        let n = self.nbs.lock().unwrap().remove(&nb);
        if let Some(Nb {
            kernel: Ks::Ready(k),
            ..
        }) = n
        {
            thread::spawn(move || k.shutdown(false));
        }
    }

    fn bye(&mut self, _ext: &Ext) {
        let all: Vec<Nb> = self.nbs.lock().unwrap().drain().map(|(_, n)| n).collect();
        let hs: Vec<_> = all
            .into_iter()
            .filter_map(|n| match n.kernel {
                Ks::Ready(k) => Some(thread::spawn(move || k.shutdown(false))),
                _ => None,
            })
            .collect();
        for h in hs {
            let _ = h.join();
        }
    }
}

/// The byte offset of a position (1-based line, 1-based byte column).
fn byte_at(text: &str, at: Pos) -> Option<usize> {
    let mut off = 0;
    for (i, line) in text.split('\n').enumerate() {
        if i + 1 == at.line as usize {
            let col = at.col as usize - 1;
            return (col <= line.len()).then_some(off + col);
        }
        off += line.len() + 1;
    }
    None
}

/// The byte offset of the n-th character.
fn char_byte(text: &str, n: usize) -> usize {
    text.char_indices()
        .nth(n)
        .map(|(b, _)| b)
        .unwrap_or(text.len())
}

/// The position of a byte offset.
fn pos_of(text: &str, off: usize) -> Pos {
    let before = &text[..off.min(text.len())];
    let line = before.matches('\n').count() as u32 + 1;
    let col = (before.len() - before.rfind('\n').map(|i| i + 1).unwrap_or(0)) as u32 + 1;
    Pos::new(line, col)
}

fn main() {
    let state = std::env::var_os("FLINT_STATE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let app = App {
        nbs: Arc::new(Mutex::new(HashMap::new())),
        cells: HashMap::new(),
        project: None,
        state,
        sink: None,
        launcher: None,
        exits: Arc::new(Mutex::new(HashMap::new())),
        picks: Arc::new(Mutex::new(HashMap::new())),
        installs: Arc::new(Mutex::new(HashMap::new())),
        pending: Arc::new(Mutex::new(HashMap::new())),
        side: Arc::new(Mutex::new(side::Side {
            cands_stale: true,
            ..Default::default()
        })),
        ticking: false,
    };
    if let Err(e) = flint_ext::run(
        &[
            Feature::Notebooks,
            Feature::Complete,
            Feature::QuickInput,
            Feature::Terminals,
            Feature::ViewTree,
        ],
        app,
    ) {
        eprintln!("jupyter: {e}");
    }
}
