// SPDX-License-Identifier: GPL-3.0-only
//! The pure parts of the operations (SyncPlan.kt, BatchRename.kt, StorageScan.kt, ExtractGuard.kt),
//! unit-tested.

use std::collections::{BTreeMap, HashMap, HashSet};

/// A file or folder in a sync, by its path relative to the folder being synced ("a/b.txt").
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyncMeta {
    pub is_dir: bool,
    pub size: u64,
    pub modified: i64,
}

/// What a one-way sync does to make the destination match the source. Nothing in the source is
/// ever changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncPlan {
    /// Folders to make, parents first.
    pub create: Vec<String>,
    /// Files missing in the destination.
    pub copy: Vec<String>,
    /// Files there but different (another size, or the source newer by more than 2 s).
    pub update: Vec<String>,
    /// With mirror: what's only in the destination, deepest first.
    pub delete: Vec<String>,
    /// A file on one side and a folder on the other (replaced with mirror, else left alone).
    pub conflicts: Vec<String>,
    pub bytes: u64,
    /// How many items the source had when this plan was made (-1: unknown).
    pub source_items: i64,
}

pub const CLOCK_SLACK_MS: i64 = 2000;

fn ancestors(rel: &str) -> Vec<String> {
    let mut out = vec![];
    let mut p = rel;
    while let Some(i) = p.rfind('/') {
        p = &p[..i];
        if p.is_empty() {
            break;
        }
        out.push(p.to_string());
    }
    out
}

impl SyncPlan {
    pub fn of(src: &HashMap<String, SyncMeta>, dst: &HashMap<String, SyncMeta>, mirror: bool) -> SyncPlan {
        let mut p = SyncPlan { source_items: src.len() as i64, ..Default::default() };
        let mut replaced: HashSet<String> = HashSet::new();
        let mut keys: Vec<&String> = src.keys().collect();
        keys.sort_by(|a, b| a.matches('/').count().cmp(&b.matches('/').count()).then(a.cmp(b)));
        for rel in keys {
            let s = src[rel];
            let d = dst.get(rel);
            let under = !replaced.is_empty() && ancestors(rel).iter().any(|a| replaced.contains(a));
            match d {
                None => add(&mut p, rel, s),
                Some(_) if under => add(&mut p, rel, s),
                Some(d) if d.is_dir != s.is_dir => {
                    p.conflicts.push(rel.clone());
                    if mirror {
                        replaced.insert(rel.clone());
                        add(&mut p, rel, s);
                    }
                }
                Some(_) if s.is_dir => {}
                Some(d) => {
                    if s.size != d.size || s.modified > d.modified + CLOCK_SLACK_MS {
                        p.update.push(rel.clone());
                        p.bytes += s.size;
                    }
                }
            }
        }
        if mirror {
            for (rel, _) in dst.iter() {
                if src.contains_key(rel) && !replaced.contains(rel) {
                    continue;
                }
                let parent_gone = ancestors(rel).iter().any(|a| dst.get(a).map(|m| m.is_dir).unwrap_or(false) && (!src.contains_key(a) || replaced.contains(a)));
                if !parent_gone {
                    p.delete.push(rel.clone());
                }
            }
            p.delete.sort_by(|a, b| b.matches('/').count().cmp(&a.matches('/').count()).then(a.cmp(b)));
        }
        p
    }

    /// The deletes of this fresh plan that may run after [confirmed] was shown: only ones that were
    /// in it, and none when the source now lists as empty while it wasn't then.
    pub fn deletes_allowed_by(&self, confirmed: &SyncPlan) -> (Vec<String>, Vec<String>) {
        if self.source_items == 0 && confirmed.source_items != 0 {
            return (vec![], self.delete.clone());
        }
        let ok: HashSet<&String> = confirmed.delete.iter().collect();
        self.delete.iter().cloned().partition(|d| ok.contains(d))
    }

    pub fn is_empty(&self) -> bool {
        self.create.is_empty() && self.copy.is_empty() && self.update.is_empty() && self.delete.is_empty() && self.conflicts.is_empty()
    }
}

fn add(p: &mut SyncPlan, rel: &str, s: SyncMeta) {
    if s.is_dir {
        p.create.push(rel.to_string());
    } else {
        p.copy.push(rel.to_string());
        p.bytes += s.size;
    }
}

// ---------- Batch rename ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenameCase {
    Keep,
    Lower,
    Upper,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenameRules {
    pub find: String,
    pub replace: String,
    pub match_case: bool,
    pub template: String,
    pub start: i64,
    pub case: RenameCase,
}

pub const NAME: &str = "{name}";

impl Default for RenameRules {
    fn default() -> Self {
        RenameRules { find: String::new(), replace: String::new(), match_case: false, template: NAME.into(), start: 1, case: RenameCase::Keep }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Invalid,
    Duplicate,
    Exists,
}

fn replace_all(s: &str, find: &str, rep: &str, match_case: bool) -> String {
    if match_case {
        return s.replace(find, rep);
    }
    let ls = s.to_lowercase();
    let lf = find.to_lowercase();
    // Lower-casing can change lengths for a few letters: then match case-sensitively instead.
    if ls.len() != s.len() || lf.len() != find.len() {
        return s.replace(find, rep);
    }
    let mut out = String::new();
    let mut i = 0;
    while let Some(j) = ls[i..].find(&lf) {
        out.push_str(&s[i..i + j]);
        out.push_str(rep);
        i += j + lf.len();
    }
    out.push_str(&s[i..]);
    out
}

fn apply_template(t: &str, name: &str, counter: i64) -> String {
    let mut out = String::new();
    let chars: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if t[t.char_indices().nth(i).map(|x| x.0).unwrap_or(t.len())..].starts_with(NAME) {
            out.push_str(name);
            i += NAME.chars().count();
        } else if chars[i] == '#' {
            let mut n = 0;
            while i < chars.len() && chars[i] == '#' {
                n += 1;
                i += 1;
            }
            out.push_str(&format!("{:0>width$}", counter, width = n));
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// The new name for [name] (a folder when [is_dir]), the [index]-th in the list.
pub fn new_name(name: &str, is_dir: bool, index: usize, r: &RenameRules) -> String {
    let dot = name.rfind('.');
    let has_ext = !is_dir && matches!(dot, Some(d) if d > 0 && d < name.len() - 1);
    let (mut base, ext) = if has_ext { (name[..dot.unwrap()].to_string(), name[dot.unwrap()..].to_string()) } else { (name.to_string(), String::new()) };
    if !r.find.is_empty() {
        base = replace_all(&base, &r.find, &r.replace, r.match_case);
    }
    base = apply_template(if r.template.is_empty() { NAME } else { &r.template }, &base, r.start + index as i64);
    base = match r.case {
        RenameCase::Keep => base,
        RenameCase::Lower => base.to_lowercase(),
        RenameCase::Upper => base.to_uppercase(),
    };
    base + &ext
}

/// The plan for [names]: each new name and its problem, if any.
pub fn rename_plan(names: &[String], dirs: &[bool], r: &RenameRules, taken: &HashSet<String>, valid: impl Fn(&str) -> bool) -> Vec<(String, Option<Problem>)> {
    let out: Vec<String> = names.iter().enumerate().map(|(i, n)| new_name(n, dirs[i], i, r)).collect();
    let mut counts: HashMap<&String, usize> = HashMap::new();
    for n in &out {
        *counts.entry(n).or_default() += 1;
    }
    out.iter()
        .enumerate()
        .map(|(i, n)| {
            let p = if *n == names[i] {
                None
            } else if !valid(n) {
                Some(Problem::Invalid)
            } else if counts[n] > 1 {
                Some(Problem::Duplicate)
            } else if taken.contains(n) {
                Some(Problem::Exists)
            } else {
                None
            };
            (n.clone(), p)
        })
        .collect()
}

// ---------- Storage analyser ----------

#[derive(Clone, Debug, Default)]
pub struct ScanNode {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub files: u64,
    /// Sub-folders, and the biggest files directly in this folder.
    pub children: Vec<ScanNode>,
    pub other_files: u64,
    pub other_bytes: u64,
    pub unreadable: u64,
}

pub const FILES_PER_FOLDER: usize = 30;

/// Keeps the biggest [FILES_PER_FOLDER] of [files] in [folder]; the rest are counted.
pub fn keep_biggest(folder: &mut ScanNode, mut files: Vec<ScanNode>) {
    files.sort_by(|a, b| b.size.cmp(&a.size));
    for (i, f) in files.into_iter().enumerate() {
        if i < FILES_PER_FOLDER {
            folder.children.push(f);
        } else {
            folder.other_files += 1;
            folder.other_bytes += f.size;
        }
    }
}

pub fn sort_tree(n: &mut ScanNode) {
    n.children.sort_by(|a, b| b.size.cmp(&a.size));
    for c in n.children.iter_mut().filter(|c| c.is_dir) {
        sort_tree(c);
    }
}

/// Bytes per file type and the biggest files overall.
#[derive(Default)]
pub struct ScanTotals {
    pub by_type: BTreeMap<String, (u64, u64)>,
    largest: Vec<ScanNode>,
    keep: usize,
}

impl ScanTotals {
    pub fn new(keep: usize) -> Self {
        ScanTotals { keep, ..Default::default() }
    }
    pub fn add_file(&mut self, f: &ScanNode, ext: &str) {
        let k = if ext.is_empty() { "—".to_string() } else { ext.to_string() };
        let e = self.by_type.entry(k).or_default();
        e.0 += f.size;
        e.1 += 1;
        if self.largest.len() < self.keep || self.largest.last().map(|l| f.size > l.size).unwrap_or(true) {
            let at = self.largest.partition_point(|x| x.size >= f.size);
            self.largest.insert(at, ScanNode { children: vec![], ..f.clone() });
            self.largest.truncate(self.keep);
        }
    }
    pub fn largest(&self) -> &[ScanNode] {
        &self.largest
    }
    pub fn types(&self) -> Vec<(String, u64, u64)> {
        let mut v: Vec<_> = self.by_type.iter().map(|(k, (b, c))| (k.clone(), *b, *c)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v
    }
}

// ---------- Extraction guard ----------

/// Stops an extraction that would fill the phone (an "archive bomb"): after 1 GiB written, the
/// free space is looked at every 8 MiB, and below 16 MiB free it stops.
pub struct ExtractGuard<F: Fn() -> Option<u64>> {
    free: F,
    written: u64,
    next: u64,
}

impl<F: Fn() -> Option<u64>> ExtractGuard<F> {
    pub const LIMIT: u64 = 1 << 30;
    pub const EVERY: u64 = 8 << 20;
    pub const RESERVE: u64 = 16 << 20;
    pub fn new(free: F) -> Self {
        ExtractGuard { free, written: 0, next: Self::LIMIT }
    }
    /// True when the extraction has to stop now.
    pub fn wrote(&mut self, n: u64) -> bool {
        self.written += n;
        if self.written < self.next {
            return false;
        }
        self.next = self.written + Self::EVERY;
        match (self.free)() {
            Some(f) => f < Self::RESERVE,
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(is_dir: bool, size: u64, modified: i64) -> SyncMeta {
        SyncMeta { is_dir, size, modified }
    }

    #[test]
    fn sync_plans() {
        let src: HashMap<String, SyncMeta> = [("a".into(), m(true, 0, 0)), ("a/x".into(), m(false, 5, 100)), ("b".into(), m(false, 3, 10_000)), ("c".into(), m(false, 1, 0))].into();
        let dst: HashMap<String, SyncMeta> = [("b".into(), m(false, 3, 1_000)), ("c".into(), m(true, 0, 0)), ("c/y".into(), m(false, 1, 0)), ("z".into(), m(false, 9, 0))].into();
        let p = SyncPlan::of(&src, &dst, false);
        assert_eq!(p.create, vec!["a"]);
        assert_eq!(p.copy, vec!["a/x"]);
        assert_eq!(p.update, vec!["b"]);
        assert_eq!(p.conflicts, vec!["c"]);
        assert!(p.delete.is_empty());
        let p = SyncPlan::of(&src, &dst, true);
        assert!(p.copy.contains(&"c".to_string()));
        assert_eq!(p.delete, vec!["c".to_string(), "z".to_string()]);
        let fresh = SyncPlan { delete: vec!["z".into(), "q".into()], source_items: 4, ..Default::default() };
        assert_eq!(fresh.deletes_allowed_by(&p), (vec!["z".into()], vec!["q".into()]));
        let empty = SyncPlan { delete: vec!["z".into()], source_items: 0, ..Default::default() };
        assert_eq!(empty.deletes_allowed_by(&p).0.len(), 0);
    }

    #[test]
    fn rename_rules() {
        let r = RenameRules { find: "img".into(), replace: "Photo".into(), template: "{name} ###".into(), ..Default::default() };
        assert_eq!(new_name("IMG_1.jpg", false, 0, &r), "Photo_1 001.jpg");
        let r = RenameRules { case: RenameCase::Upper, ..Default::default() };
        assert_eq!(new_name("a.b.txt", false, 0, &r), "A.B.txt");
        assert_eq!(new_name(".bashrc", false, 0, &r), ".BASHRC");
        let names = vec!["a.txt".to_string(), "b.txt".to_string()];
        let r = RenameRules { template: "x".into(), ..Default::default() };
        let plan = rename_plan(&names, &[false, false], &r, &HashSet::new(), |_| true);
        assert_eq!(plan[0].1, Some(Problem::Duplicate));
        let r = RenameRules { template: "c".into(), start: 1, ..Default::default() };
        let plan = rename_plan(&names[..1], &[false], &r, &["c.txt".to_string()].into(), |_| true);
        assert_eq!(plan[0].1, Some(Problem::Exists));
    }

    #[test]
    fn guard_and_totals() {
        let mut g = ExtractGuard::new(|| Some(1));
        assert!(!g.wrote(1000));
        assert!(g.wrote(1 << 30));
        let mut t = ScanTotals::new(2);
        for (i, s) in [5u64, 1, 9, 3].iter().enumerate() {
            t.add_file(&ScanNode { name: format!("f{i}"), size: *s, ..Default::default() }, "txt");
        }
        assert_eq!(t.largest().iter().map(|x| x.size).collect::<Vec<_>>(), vec![9, 5]);
        assert_eq!(t.types()[0], ("txt".into(), 18, 4));
    }
}
