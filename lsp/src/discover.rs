//! Finds what to index: workspace SQL files, installed dbt packages
//! (`site-packages/dbt/include/*`), and the adapter dispatch chain.

use crate::index::Index;
use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

/// `initializationOptions` (Zed: `lsp.dbt-sql-lsp.initialization_options`).
#[derive(Default, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase", default)]
pub struct Options {
    /// First adapter in the dispatch chain, e.g. `risingwave`. Detected from
    /// `dbt/include/<adapter>/` in the workspace when unset.
    pub adapter: Option<String>,
    /// Full dispatch chain, e.g. `["risingwave", "postgres", "default"]`.
    pub adapter_chain: Option<Vec<String>>,
    /// Extra directories of macros to index (e.g. a dbt-core checkout).
    pub package_paths: Vec<PathBuf>,
    /// Python interpreter used to locate installed dbt packages.
    pub python: Option<String>,
}

const SKIP_DIRS: &[&str] = &[
    ".git", "target", "node_modules", "logs", "__pycache__", ".venv", "venv", ".tox",
    ".mypy_cache", ".pytest_cache", ".ruff_cache", "dist", "build",
];

pub struct Report {
    pub workspace_files: usize,
    pub package_dirs: Vec<PathBuf>,
}

pub fn build(roots: &[PathBuf], opts: &Options) -> (Index, Report) {
    let mut index = Index::default();
    let mut workspace_adapters = BTreeSet::new();
    let mut workspace_files = 0;

    for root in roots {
        for entry in WalkDir::new(root)
            .into_iter()
            .filter_entry(|e| !(e.file_type().is_dir() && SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref())))
            .filter_map(Result::ok)
        {
            let path = entry.path();
            if entry.file_name() == "dbt_project.yml" {
                if let Some(adapter) = include_adapter_name(path) {
                    workspace_adapters.insert(adapter);
                }
            }
            if path.extension().is_some_and(|e| e == "sql") {
                if let Ok(text) = std::fs::read_to_string(path) {
                    index.add_file(path, &text, None);
                    workspace_files += 1;
                }
            }
        }
    }

    let site_packages = site_packages(roots, opts);
    let mut package_dirs = Vec::new();
    for site in &site_packages {
        let Ok(entries) = std::fs::read_dir(site.join("dbt/include")) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            // The workspace copy of an adapter wins over its installed copy.
            if entry.path().is_dir() && !workspace_adapters.contains(&name) && !name.starts_with("__") && name != "starter_project" {
                package_dirs.push(entry.path());
            }
        }
    }
    package_dirs.extend(opts.package_paths.iter().cloned());
    package_dirs.sort();
    package_dirs.dedup();

    for dir in &package_dirs {
        let label = dir.file_name().map(|n| n.to_string_lossy().to_string());
        for entry in WalkDir::new(dir).into_iter().filter_map(Result::ok) {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "sql") {
                if let Ok(text) = std::fs::read_to_string(path) {
                    index.add_file(path, &text, label.as_deref());
                }
            }
        }
    }

    index.chain = match &opts.adapter_chain {
        Some(chain) => chain.clone(),
        None => {
            let first = opts.adapter.clone().or_else(|| workspace_adapters.iter().next().cloned());
            adapter_chain(first, roots, &site_packages)
        }
    };

    (index, Report { workspace_files, package_dirs })
}

/// `.../dbt/include/<adapter>/dbt_project.yml` -> `<adapter>`.
fn include_adapter_name(dbt_project: &Path) -> Option<String> {
    let adapter_dir = dbt_project.parent()?;
    let include = adapter_dir.parent()?;
    let dbt = include.parent()?;
    (include.file_name()? == "include" && dbt.file_name()? == "dbt")
        .then(|| adapter_dir.file_name().unwrap().to_string_lossy().to_string())
        .filter(|name| name != "global_project")
}

/// `[adapter, its dependencies..., "default"]`, following
/// `AdapterPlugin(dependencies=[...])` in each adapter's `__init__.py`.
fn adapter_chain(first: Option<String>, roots: &[PathBuf], site_packages: &[PathBuf]) -> Vec<String> {
    let deps_re = Regex::new(r#"dependencies\s*=\s*\[([^\]]*)\]"#).unwrap();
    let name_re = Regex::new(r#"["']([A-Za-z0-9_]+)["']"#).unwrap();
    let mut chain = Vec::new();
    let mut queue: Vec<String> = first.into_iter().collect();
    while let Some(adapter) = queue.pop() {
        if chain.contains(&adapter) || adapter == "default" {
            continue;
        }
        let init = roots
            .iter()
            .chain(site_packages)
            .map(|base| base.join("dbt/adapters").join(&adapter).join("__init__.py"))
            .find_map(|p| std::fs::read_to_string(p).ok());
        chain.push(adapter);
        if let Some(caps) = init.as_deref().and_then(|t| deps_re.captures(t)) {
            let deps: Vec<String> = name_re.captures_iter(&caps[1]).map(|c| c[1].to_string()).collect();
            queue.extend(deps.into_iter().rev());
        }
    }
    chain.push("default".into());
    chain
}

/// Candidate `site-packages` directories: workspace virtualenvs, `$VIRTUAL_ENV`,
/// and whatever the configured (or default) Python imports `dbt` from.
fn site_packages(roots: &[PathBuf], opts: &Options) -> Vec<PathBuf> {
    let mut envs: Vec<PathBuf> = Vec::new();
    for root in roots {
        envs.push(root.join(".venv"));
        envs.push(root.join("venv"));
        if let Ok(entries) = std::fs::read_dir(root.join(".tox")) {
            envs.extend(entries.flatten().map(|e| e.path()));
        }
    }
    if let Some(venv) = std::env::var_os("VIRTUAL_ENV") {
        envs.push(PathBuf::from(venv));
    }

    let mut out = Vec::new();
    for env in &envs {
        let Ok(entries) = std::fs::read_dir(env.join("lib")) else { continue };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("python") {
                out.push(entry.path().join("site-packages"));
            }
        }
    }

    let pythons: Vec<String> = match &opts.python {
        Some(p) => vec![p.clone()],
        None => envs
            .iter()
            .map(|e| e.join("bin/python"))
            .filter(|p| p.exists())
            .map(|p| p.to_string_lossy().to_string())
            .chain(["python3".to_string()])
            .collect(),
    };
    for python in pythons {
        let script = "import os, dbt.include as m; print('\\n'.join(os.path.dirname(os.path.dirname(p)) for p in m.__path__))";
        let Ok(output) = Command::new(&python)
            .args(["-c", script])
            .current_dir(roots.first().map(PathBuf::as_path).unwrap_or(Path::new(".")))
            .output()
        else {
            continue;
        };
        if output.status.success() {
            out.extend(String::from_utf8_lossy(&output.stdout).lines().map(PathBuf::from));
            break;
        }
    }

    out.retain(|p| p.join("dbt/include").is_dir());
    out.sort();
    out.dedup();
    out
}
