//! The Notebook view in the sidebar: a tree with one node per open notebook (its outline from the
//! Markdown cells' headings, its variables when the kernel can list them, its kernel with
//! Interrupt, Restart and Change) and the kernels of every language, each installed from here.

use crate::kernel::{Candidate, Group};
use flint_ext::notebook::{CellId, KernelState, NbId};
use flint_ext::views::{Icon, Kids, Node, Patch, ViewColor, Where};
use flint_ext::{Doc, View};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// What the view shows, kept as events come.
#[derive(Default)]
pub struct Side {
    pub view: Option<View>,
    pub visible: bool,
    /// The actions are defined once per instance.
    pub actions: bool,
    /// Something it shows changed: the next tick draws it.
    pub dirty: bool,
    /// Each cell document's language (`0 opened DOC VERSION LANG -`).
    pub langs: HashMap<Doc, String>,
    /// A notebook's cell documents in order, and each one's cell.
    pub cells: HashMap<NbId, Vec<Doc>>,
    pub ids: HashMap<Doc, (NbId, CellId)>,
    /// The kernel button's label and state, and since when.
    pub kernel: HashMap<NbId, (String, KernelState, Instant)>,
    /// name, type, value
    pub vars: HashMap<NbId, Vec<[String; 3]>>,
    /// Notebooks whose variables are asked for again at the next tick.
    pub vars_dirty: HashSet<NbId>,
    /// The kernels of this computer (looked for off the handler's thread), and whether to look again.
    pub cands: Vec<Candidate>,
    pub cands_stale: bool,
}

/// A Markdown cell's headings: level and text (fenced code left out).
pub fn headings(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut fence = false;
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        let level = t.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&level) && t[level..].starts_with(' ') {
            let title = t[level..].trim().trim_end_matches('#').trim();
            if !title.is_empty() {
                out.push((level, title.to_string()));
            }
        }
    }
    out
}

/// The text/plain of a Python str (its repr) as the string itself.
pub fn unrepr(s: &str) -> Option<String> {
    let s = s.trim();
    let q = s.chars().next().filter(|c| *c == '\'' || *c == '"')?;
    if s.len() < 2 || !s.ends_with(q) {
        return None;
    }
    let mut out = String::new();
    let mut it = s[1..s.len() - 1].chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('\\') => out.push('\\'),
            Some('\'') => out.push('\''),
            Some('"') => out.push('"'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    Some(out)
}

/// One expression that lists a Python kernel's variables as JSON: name, type, a short value.
pub const PY_VARS: &str = "__import__('json').dumps([[k, type(v).__name__, (' x '.join(map(str, v.shape)) if isinstance(getattr(v, 'shape', None), tuple) and len(v.shape) > 0 else __import__('reprlib').repr(v))[:80]] for k, v in list(globals().items()) if not k.startswith('_') and k not in ('In', 'Out', 'exit', 'quit', 'get_ipython', 'open') and type(v).__name__ not in ('module', 'function', 'type', 'builtin_function_or_method', 'ABCMeta', 'method')][:200])";

/// The rows of PY_VARS's answer.
pub fn parse_vars(text_plain: &str) -> Vec<[String; 3]> {
    let Some(json) = unrepr(text_plain) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<Vec<Vec<String>>>(&json) else {
        return Vec::new();
    };
    v.into_iter()
        .filter(|r| r.len() == 3)
        .map(|r| [r[0].clone(), r[1].clone(), r[2].clone()])
        .collect()
}

fn ago(since: Instant) -> String {
    let s = since.elapsed().as_secs();
    match s {
        0..=59 => format!("{s} s"),
        60..=3599 => format!("{} min", s / 60),
        _ => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

/// A node and its children, written as `kids` ops parent first.
pub struct Tree {
    pub node: Node,
    pub kids: Vec<Tree>,
}

impl Tree {
    pub fn leaf(node: Node) -> Tree {
        Tree {
            node,
            kids: Vec::new(),
        }
    }
}

fn write(p: &mut Patch, parent: &[u8], kids: &[Tree]) {
    let nodes: Vec<Node> = kids.iter().map(|t| t.node.clone()).collect();
    p.kids(parent, &nodes, false);
    for k in kids {
        if !k.kids.is_empty() {
            let id = k.node.id().to_vec();
            write(p, &id, &k.kids);
        }
    }
}

/// An outline: headings nested by level under `parent`.
fn outline(nb: NbId, heads: &[(CellId, usize, String)]) -> Vec<Tree> {
    // (level, tree) stack: a heading goes under the nearest earlier one of a lower level
    fn place(stack: &mut Vec<(usize, Tree)>, roots: &mut Vec<Tree>, level: usize) {
        while stack.last().is_some_and(|(l, _)| *l >= level) {
            let (_, done) = stack.pop().unwrap();
            match stack.last_mut() {
                Some((_, parent)) => parent.kids.push(done),
                None => roots.push(done),
            }
        }
    }
    let mut roots = Vec::new();
    let mut stack: Vec<(usize, Tree)> = Vec::new();
    for (i, (cell, level, title)) in heads.iter().enumerate() {
        place(&mut stack, &mut roots, *level);
        stack.push((
            *level,
            Tree::leaf(Node::new(format!("n{nb}/o/{cell}/{i}"), title)),
        ));
    }
    place(&mut stack, &mut roots, 0);
    // a node with children is collapsible, and shown open
    fn kinds(t: &mut Tree) {
        if !t.kids.is_empty() {
            t.node = t.node.clone().kids(Kids::Open);
            t.kids.iter_mut().for_each(kinds);
        }
    }
    roots.iter_mut().for_each(kinds);
    roots
}

/// One open notebook for [`build`]: its id, file name and headings (cell, level, title).
pub struct NbRow {
    pub nb: NbId,
    pub name: String,
    pub heads: Vec<(CellId, usize, String)>,
    /// Whether its kernel can list variables (Python).
    pub has_vars: bool,
}

/// The whole view as one patch.
pub fn build(side: &mut Side, nbs: &[NbRow]) -> Patch {
    let mut p = Patch::new();
    if !std::mem::replace(&mut side.actions, true) {
        p.action("new", Some("plus"), Where::Title, "New Notebook...");
        p.action("refresh", Some("refresh"), Where::Title, "Look for Kernels Again");
        p.action("interrupt", Some("stop"), Where::Node, "Interrupt the Kernel");
        p.action("restart", Some("restart"), Where::Node, "Restart the Kernel");
        p.action("change", Some("sliders"), Where::Node, "Change the Kernel...");
        p.action("install", Some("plus"), Where::Node, "Install This Kernel");
    }
    let mut roots = Vec::new();
    for row in nbs {
        let nb = row.nb;
        let (label, state, since) = side
            .kernel
            .get(&nb)
            .cloned()
            .unwrap_or_else(|| ("No kernel".to_string(), KernelState::None, Instant::now()));
        let mut kids = Vec::new();
        let heads = outline(nb, &row.heads);
        kids.push(Tree {
            node: Node::new(format!("n{nb}/o"), "Outline")
                .kids(if heads.is_empty() { Kids::Leaf } else { Kids::Open })
                .desc(if heads.is_empty() { "no headings yet" } else { "" }),
            kids: heads,
        });
        if row.has_vars {
            let vars = side.vars.get(&nb).cloned().unwrap_or_default();
            kids.push(Tree {
                node: Node::new(format!("n{nb}/v"), "Variables")
                    .kids(if vars.is_empty() { Kids::Leaf } else { Kids::Open })
                    .desc(if vars.is_empty() { "none yet" } else { "" })
                    .badge(vars.len() as u32),
                kids: vars
                    .iter()
                    .map(|[name, ty, value]| {
                        Tree::leaf(
                            Node::new(format!("n{nb}/v/{name}"), name)
                                .desc(&format!("{ty}  {value}"))
                                .tip(&format!("{name}: {ty}\n{value}")),
                        )
                    })
                    .collect(),
            });
        }
        let (word, color) = match state {
            KernelState::Idle => (format!("idle \u{b7} up {}", ago(since)), ViewColor::Success),
            KernelState::Busy => (format!("busy {}", ago(since)), ViewColor::Warning),
            KernelState::Starting => ("starting".to_string(), ViewColor::Warning),
            KernelState::Dead => ("stopped".to_string(), ViewColor::Error),
            KernelState::None => ("not started".to_string(), ViewColor::Muted),
        };
        kids.push(Tree::leaf(
            Node::new(format!("n{nb}/k"), &label)
                .desc(&word)
                .icon(Icon::named("dot"), Some(color))
                .inline(&["interrupt", "restart", "change"])
                .menu(&["interrupt", "restart", "change"]),
        ));
        roots.push(Tree {
            node: Node::new(format!("n{nb}"), &row.name)
                .kids(Kids::Open)
                .icon(Icon::file(&row.name), None)
                .menu(&["interrupt", "restart", "change"]),
            kids,
        });
    }
    let mut langs = Vec::new();
    for (i, c) in side.cands.iter().enumerate() {
        let mut n = Node::new(format!("K/{i}"), &c.name).desc(&c.detail).tip(&if c.problem.is_empty() {
            c.argv.join(" ")
        } else {
            c.problem.clone()
        });
        n = if c.problem.is_empty() {
            n.icon(Icon::named("check"), Some(ViewColor::Success))
        } else if c.install.is_some() {
            n.icon(Icon::named("plus"), Some(ViewColor::Muted))
                .color(ViewColor::Muted)
                .inline(&["install"])
                .menu(&["install"])
        } else {
            n.icon(Icon::named("info"), Some(ViewColor::Warning))
                .color(ViewColor::Muted)
        };
        langs.push(Tree::leaf(n));
    }
    let ready = side.cands.iter().filter(|c| c.problem.is_empty()).count();
    roots.push(Tree {
        node: Node::new("K", "Kernels")
            .kids(if nbs.is_empty() { Kids::Open } else { Kids::Closed })
            .desc(&if side.cands.is_empty() {
                "looking...".to_string()
            } else {
                format!("{ready} ready")
            }),
        kids: langs,
    });
    write(&mut p, b"", &roots);
    p
}

/// What a node id names.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Notebook(NbId),
    Heading(NbId, CellId),
    Kernel(usize),
    Other,
}

pub fn target(id: &[u8]) -> Target {
    let Ok(s) = std::str::from_utf8(id) else {
        return Target::Other;
    };
    if let Some(i) = s.strip_prefix("K/").and_then(|i| i.parse().ok()) {
        return Target::Kernel(i);
    }
    let Some(rest) = s.strip_prefix('n') else {
        return Target::Other;
    };
    let mut parts = rest.split('/');
    let Some(nb) = parts.next().and_then(|n| n.parse().ok()) else {
        return Target::Other;
    };
    match (parts.next(), parts.next().and_then(|c| c.parse().ok())) {
        (Some("o"), Some(cell)) => Target::Heading(nb, cell),
        _ => Target::Notebook(nb),
    }
}

/// Candidates in the order the view lists them.
pub fn order(mut cands: Vec<Candidate>) -> Vec<Candidate> {
    cands.sort_by_key(|c| match c.group {
        Group::Project => 0,
        Group::Language => 1,
        Group::Other => 2,
    });
    cands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_and_fences() {
        let h = headings("# Sales\ntext\n## Load ##\n```\n# not one\n```\n#nospace\n### Deep");
        assert_eq!(
            h,
            vec![(1, "Sales".to_string()), (2, "Load".to_string()), (3, "Deep".to_string())]
        );
    }

    #[test]
    fn python_repr() {
        assert_eq!(unrepr("'[[\"x\", \"int\", \"1\"]]'").unwrap(), "[[\"x\", \"int\", \"1\"]]");
        assert_eq!(unrepr("'it\\'s \\\\n'").unwrap(), "it's \\n");
        let rows = parse_vars("'[[\"df\", \"DataFrame\", \"1204 x 4\"], [\"s\", \"str\", \"\\'a\\'\"]]'");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], ["df".to_string(), "DataFrame".to_string(), "1204 x 4".to_string()]);
        assert_eq!(rows[1][2], "'a'");
    }

    #[test]
    fn outline_nests_by_level() {
        let heads = vec![
            (1, 1, "A".to_string()),
            (1, 2, "A1".to_string()),
            (2, 2, "A2".to_string()),
            (3, 1, "B".to_string()),
        ];
        let t = outline(7, &heads);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].kids.len(), 2);
        assert_eq!(t[1].kids.len(), 0);
        assert_eq!(t[0].kids[1].node.id(), b"n7/o/2/2");
    }

    #[test]
    fn targets() {
        assert_eq!(target(b"n7/o/2/5"), Target::Heading(7, 2));
        assert_eq!(target(b"n7/k"), Target::Notebook(7));
        assert_eq!(target(b"n7"), Target::Notebook(7));
        assert_eq!(target(b"K/3"), Target::Kernel(3));
        assert_eq!(target(b"K"), Target::Other);
    }

    #[test]
    fn the_patch_encodes() {
        let mut side = Side {
            cands: crate::langs::candidates(),
            ..Default::default()
        };
        let rows = [NbRow {
            nb: 1,
            name: "a.ipynb".into(),
            heads: vec![(1, 1, "T".into())],
            has_vars: true,
        }];
        let p = build(&mut side, &rows);
        assert!(p.encode().is_ok());
    }
}
