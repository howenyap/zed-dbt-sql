//! Macro index: parses `{% macro %}` definitions out of SQL files and resolves
//! names the way `adapter.dispatch` does.

use regex::Regex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Macro,
    Materialization,
    Test,
}

#[derive(Clone, Debug)]
pub struct MacroDef {
    pub kind: Kind,
    pub name: String,
    /// Header as written, e.g. `{% macro foo(a, b=none) %}` (whitespace-normalised).
    pub header: String,
    pub doc: Option<String>,
    pub path: PathBuf,
    /// Byte range of the name within the file.
    pub name_start: usize,
    pub name_end: usize,
    /// Byte range of the whole definition, header through `endmacro`.
    pub def_start: usize,
    pub def_end: usize,
    /// Source of the whole definition, header through `endmacro`.
    pub source: String,
    /// `None` for the workspace, otherwise the package (e.g. `dbt`, `dbt_postgres`).
    pub package: Option<String>,
}

#[derive(Default)]
pub struct Index {
    /// Macro name -> definitions (several when packages override each other).
    pub macros: HashMap<String, Vec<MacroDef>>,
    /// Model name (file stem) -> path, for `ref('...')`.
    pub models: HashMap<String, PathBuf>,
    /// Adapter search order for dispatch, ending with `default`.
    pub chain: Vec<String>,
    /// Every indexed file with its package label and current text.
    pub files: HashMap<PathBuf, FileEntry>,
}

pub struct FileEntry {
    pub package: Option<String>,
    pub text: String,
}

fn def_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?s)\{%[-+]?\s*(macro|materialization|test)\s+([A-Za-z_][A-Za-z0-9_]*)(.*?)[-+]?%\}",
        )
        .unwrap()
    })
}

fn end_regex(kind: Kind) -> &'static Regex {
    static MACRO: OnceLock<Regex> = OnceLock::new();
    static MAT: OnceLock<Regex> = OnceLock::new();
    static TEST: OnceLock<Regex> = OnceLock::new();
    let (cell, tag) = match kind {
        Kind::Macro => (&MACRO, "endmacro"),
        Kind::Materialization => (&MAT, "endmaterialization"),
        Kind::Test => (&TEST, "endtest"),
    };
    cell.get_or_init(|| Regex::new(&format!(r"\{{%[-+]?\s*{tag}\s*[-+]?%\}}")).unwrap())
}

/// Parse every macro-like definition in `text`.
pub fn parse_defs(path: &Path, text: &str, package: Option<&str>) -> Vec<MacroDef> {
    let mut out = Vec::new();
    for caps in def_regex().captures_iter(text) {
        let whole = caps.get(0).unwrap();
        let kind = match &caps[1] {
            "macro" => Kind::Macro,
            "materialization" => Kind::Materialization,
            _ => Kind::Test,
        };
        let name = caps.get(2).unwrap();
        let def_end = end_regex(kind)
            .find_at(text, whole.end())
            .map(|m| m.end())
            .unwrap_or(whole.end());
        out.push(MacroDef {
            kind,
            name: name.as_str().to_string(),
            header: whole.as_str().split_whitespace().collect::<Vec<_>>().join(" "),
            doc: doc_comment_before(text, whole.start()),
            path: path.to_path_buf(),
            name_start: name.start(),
            name_end: name.end(),
            def_start: whole.start(),
            def_end,
            source: text[whole.start()..def_end].to_string(),
            package: package.map(str::to_string),
        });
    }
    out
}

/// A `{# ... #}` comment that directly precedes `offset` (only whitespace between).
fn doc_comment_before(text: &str, offset: usize) -> Option<String> {
    let before = text[..offset].trim_end();
    let body_end = before.strip_suffix("#}")?.trim_end_matches('-');
    let start = body_end.rfind("{#")?;
    let body = body_end[start + 2..].trim_start_matches('-');
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let doc = lines.join("\n").trim().to_string();
    (!doc.is_empty()).then_some(doc)
}

impl Index {
    pub fn add_file(&mut self, path: &Path, text: &str, package: Option<&str>) {
        self.remove_file(path);
        for def in parse_defs(path, text, package) {
            self.macros.entry(def.name.clone()).or_default().push(def);
        }
        self.files.insert(
            path.to_path_buf(),
            FileEntry { package: package.map(str::to_string), text: text.to_string() },
        );
        if package.is_none() && path.components().any(|c| c.as_os_str() == "models") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                self.models.insert(stem.to_string(), path.to_path_buf());
            }
        }
    }

    pub fn remove_file(&mut self, path: &Path) {
        self.macros.retain(|_, defs| {
            defs.retain(|d| d.path != path);
            !defs.is_empty()
        });
    }

    /// Split `risingwave__foo` into (`risingwave`, `foo`) when the prefix is a
    /// known adapter (or any prefix that has a matching dispatcher).
    pub fn split_dispatch<'a>(&self, name: &'a str) -> Option<(&'a str, &'a str)> {
        let (prefix, base) = name.split_once("__")?;
        if prefix.is_empty() || base.is_empty() {
            return None;
        }
        let known = self.chain.iter().any(|a| a == prefix)
            || ["default", "postgres", "redshift", "snowflake", "bigquery", "spark", "duckdb"]
                .contains(&prefix)
            || self.macros.contains_key(base);
        known.then_some((prefix, base))
    }

    /// The base name that `adapter.dispatch` would be called with.
    pub fn base_name<'a>(&self, name: &'a str) -> &'a str {
        self.split_dispatch(name).map(|(_, b)| b).unwrap_or(name)
    }

    /// Implementations in dispatch order for `base`: `(adapter, definition)`.
    pub fn dispatch_candidates(&self, base: &str) -> Vec<(String, &MacroDef)> {
        let mut out = Vec::new();
        for adapter in &self.chain {
            if let Some(defs) = self.macros.get(&format!("{adapter}__{base}")) {
                for d in prefer_workspace(defs) {
                    out.push((adapter.clone(), d));
                }
            }
        }
        out
    }

    /// Everything `name` could refer to, most relevant first: the
    /// implementation dispatch would actually run, other implementations, then
    /// the dispatcher / plain definition.
    pub fn resolve(&self, name: &str) -> Vec<&MacroDef> {
        let base = self.base_name(name);
        let mut out: Vec<&MacroDef> = Vec::new();
        let exact = self.macros.get(name).map(|v| prefer_workspace(v)).unwrap_or_default();
        let impls = self.dispatch_candidates(base);

        if name != base {
            // Cursor is on a specific implementation: that first.
            out.extend(exact.iter().copied());
            out.extend(impls.iter().map(|(_, d)| *d));
            if let Some(defs) = self.macros.get(base) {
                out.extend(prefer_workspace(defs));
            }
        } else {
            out.extend(impls.iter().map(|(_, d)| *d));
            out.extend(exact.iter().copied());
        }

        let mut seen = std::collections::HashSet::new();
        out.retain(|d| seen.insert((d.path.clone(), d.name_start)));
        out
    }
}

/// When the same macro exists in the workspace and in an installed package,
/// show the workspace copy first.
fn prefer_workspace(defs: &[MacroDef]) -> Vec<&MacroDef> {
    let mut v: Vec<&MacroDef> = defs.iter().collect();
    v.sort_by_key(|d| d.package.is_some());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"
{# Builds the table. #}
{% macro risingwave__create_table_as(temporary, relation, sql) -%}
  create table {{ relation }} as {{ sql }}
{%- endmacro %}

{% macro create_table_as(temporary, relation, compiled_code) -%}
  {{ adapter.dispatch('create_table_as', 'dbt')(temporary, relation, compiled_code) }}
{%- endmacro %}

{% macro default__create_table_as(temporary, relation, sql) -%}
  create table {{ relation }} as ({{ sql }})
{%- endmacro %}

{% materialization table, adapter='risingwave' %}
  {{ return({'relations': []}) }}
{% endmaterialization %}
"#;

    fn index() -> Index {
        let mut idx = Index { chain: vec!["risingwave".into(), "postgres".into(), "default".into()], ..Default::default() };
        idx.add_file(Path::new("/w/macros/a.sql"), SRC, None);
        idx
    }

    #[test]
    fn parses_defs_with_docs() {
        let defs = parse_defs(Path::new("a.sql"), SRC, None);
        let names: Vec<_> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["risingwave__create_table_as", "create_table_as", "default__create_table_as", "table"]);
        assert_eq!(defs[0].doc.as_deref(), Some("Builds the table."));
        assert!(defs[0].source.ends_with("{%- endmacro %}"));
        assert_eq!(defs[3].kind, Kind::Materialization);
    }

    #[test]
    fn dispatcher_resolves_to_adapter_impl_first() {
        let idx = index();
        let names: Vec<_> = idx.resolve("create_table_as").iter().map(|d| d.name.clone()).collect();
        assert_eq!(names, ["risingwave__create_table_as", "default__create_table_as", "create_table_as"]);
    }

    #[test]
    fn impl_resolves_to_itself_then_siblings() {
        let idx = index();
        let names: Vec<_> = idx.resolve("default__create_table_as").iter().map(|d| d.name.clone()).collect();
        assert_eq!(names, ["default__create_table_as", "risingwave__create_table_as", "create_table_as"]);
    }

    #[test]
    fn reindex_replaces_old_defs() {
        let mut idx = index();
        idx.add_file(Path::new("/w/macros/a.sql"), "{% macro only() %}{% endmacro %}", None);
        assert!(idx.macros.contains_key("only"));
        assert!(!idx.macros.contains_key("create_table_as"));
    }
}
