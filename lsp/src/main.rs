//! `dbt-sql-lsp`: a small language server for reviewing dbt adapter macros.
//!
//! - Go to definition on a macro call resolves `adapter.dispatch` the way dbt
//!   does for the detected adapter (e.g. risingwave -> postgres -> default).
//! - Hover shows the signature, doc comment, dispatch chain and the source of
//!   the implementation that actually runs.
//! - References, document/workspace symbols, and completion of macro names.

mod discover;
mod index;

use index::{Index, Kind, MacroDef};
use lsp_server::{Connection, ExtractError, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument,
    Notification as _,
};
use lsp_types::request::{
    Completion, DocumentSymbolRequest, GotoDefinition, HoverRequest, References,
    WorkspaceSymbolRequest,
};
use lsp_types::*;
use std::collections::HashMap;
use std::error::Error;
use std::path::{Path, PathBuf};

const HOVER_SOURCE_LINES: usize = 30;

struct Server {
    index: Index,
    open: HashMap<PathBuf, String>,
    roots: Vec<PathBuf>,
}

fn main() -> Result<(), Box<dyn Error + Sync + Send>> {
    if std::env::args().any(|a| a == "--version") {
        println!("dbt-sql-lsp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let (connection, io_threads) = Connection::stdio();
    let capabilities = ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        definition_provider: Some(OneOf::Left(true)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        references_provider: Some(OneOf::Left(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        completion_provider: Some(CompletionOptions::default()),
        ..Default::default()
    };
    let init = connection.initialize(serde_json::to_value(capabilities)?)?;
    let params: InitializeParams = serde_json::from_value(init)?;
    let opts: discover::Options = params
        .initialization_options
        .clone()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();

    let mut roots: Vec<PathBuf> = params
        .workspace_folders
        .iter()
        .flatten()
        .filter_map(|f| f.uri.to_file_path().ok())
        .collect();
    #[allow(deprecated)]
    if roots.is_empty() {
        roots.extend(params.root_uri.and_then(|u| u.to_file_path().ok()));
    }

    let started = std::time::Instant::now();
    let (index, report) = discover::build(&roots, &opts);
    eprintln!(
        "dbt-sql-lsp: indexed {} workspace files and {} package dirs ({} macro names) in {:?}; dispatch chain: {}",
        report.workspace_files,
        report.package_dirs.len(),
        index.macros.len(),
        started.elapsed(),
        index.chain.join(" -> "),
    );
    for dir in &report.package_dirs {
        eprintln!("dbt-sql-lsp: package dir {}", dir.display());
    }

    let mut server = Server { index, open: HashMap::new(), roots };
    server.run(&connection)?;
    // The writer thread exits only once every sender is dropped.
    drop(connection);
    io_threads.join()?;
    Ok(())
}

impl Server {
    fn run(&mut self, conn: &Connection) -> Result<(), Box<dyn Error + Sync + Send>> {
        for msg in &conn.receiver {
            match msg {
                Message::Request(req) => {
                    if conn.handle_shutdown(&req)? {
                        return Ok(());
                    }
                    let resp = self.handle_request(req);
                    conn.sender.send(Message::Response(resp))?;
                }
                Message::Notification(note) => self.handle_notification(note),
                Message::Response(_) => {}
            }
        }
        Ok(())
    }

    fn handle_request(&mut self, req: Request) -> Response {
        let id = req.id.clone();
        macro_rules! route {
            ($req:expr, $($ty:ty => $handler:ident),* $(,)?) => {{
                let req = $req;
                $(
                    let req = match cast::<$ty>(req) {
                        Ok((id, params)) => return ok(id, self.$handler(params)),
                        Err(req) => req,
                    };
                )*
                let _ = req;
            }};
        }
        route!(req,
            GotoDefinition => definition,
            HoverRequest => hover,
            References => references,
            DocumentSymbolRequest => document_symbols,
            WorkspaceSymbolRequest => workspace_symbols,
            Completion => completion,
        );
        Response::new_err(id, lsp_server::ErrorCode::MethodNotFound as i32, "unsupported".into())
    }

    fn handle_notification(&mut self, note: Notification) {
        let update = |this: &mut Self, uri: &Url, text: Option<String>| {
            let Ok(path) = uri.to_file_path() else { return };
            match text {
                Some(text) => {
                    let package = this.index.files.get(&path).and_then(|f| f.package.clone());
                    this.index.add_file(&path, &text, package.as_deref());
                    this.open.insert(path, text);
                }
                None => {
                    this.open.remove(&path);
                }
            }
        };
        match note.method.as_str() {
            DidOpenTextDocument::METHOD => {
                if let Ok(p) = serde_json::from_value::<DidOpenTextDocumentParams>(note.params) {
                    update(self, &p.text_document.uri, Some(p.text_document.text));
                }
            }
            DidChangeTextDocument::METHOD => {
                if let Ok(p) = serde_json::from_value::<DidChangeTextDocumentParams>(note.params) {
                    if let Some(change) = p.content_changes.into_iter().last() {
                        update(self, &p.text_document.uri, Some(change.text));
                    }
                }
            }
            DidSaveTextDocument::METHOD => {}
            DidCloseTextDocument::METHOD => {
                if let Ok(p) = serde_json::from_value::<DidCloseTextDocumentParams>(note.params) {
                    // Keep the last text indexed; just stop treating it as open.
                    update(self, &p.text_document.uri, None);
                }
            }
            _ => {}
        }
    }

    fn text(&self, path: &Path) -> Option<&str> {
        self.open
            .get(path)
            .map(String::as_str)
            .or_else(|| self.index.files.get(path).map(|f| f.text.as_str()))
    }

    /// The identifier under the cursor and the full line it sits on.
    fn word_at(&self, pos: &TextDocumentPositionParams) -> Option<(String, String)> {
        let path = pos.text_document.uri.to_file_path().ok()?;
        let text = self.text(&path)?;
        let offset = position_to_offset(text, pos.position)?;
        let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let start = text[..offset].rfind(|c: char| !is_word(c)).map(|i| i + 1).unwrap_or(0);
        let end = text[offset..].find(|c: char| !is_word(c)).map(|i| offset + i).unwrap_or(text.len());
        if start >= end {
            return None;
        }
        let line_start = text[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line_end = text[end..].find('\n').map(|i| end + i).unwrap_or(text.len());
        Some((text[start..end].to_string(), text[line_start..line_end].to_string()))
    }

    fn location(&self, def: &MacroDef) -> Option<Location> {
        let text = self.text(&def.path)?;
        Some(Location {
            uri: Url::from_file_path(&def.path).ok()?,
            range: Range {
                start: offset_to_position(text, def.name_start),
                end: offset_to_position(text, def.name_end),
            },
        })
    }

    fn display_path(&self, path: &Path) -> String {
        for root in &self.roots {
            if let Ok(rel) = path.strip_prefix(root) {
                return rel.display().to_string();
            }
        }
        // Package files: show from `dbt/include/...` onwards.
        let s = path.display().to_string();
        match s.find("/dbt/include/") {
            Some(i) => s[i + 1..].to_string(),
            None => s,
        }
    }

    fn line_of(&self, def: &MacroDef) -> u32 {
        self.text(&def.path).map(|t| offset_to_position(t, def.name_start).line + 1).unwrap_or(0)
    }

    fn definition(&mut self, params: GotoDefinitionParams) -> Option<GotoDefinitionResponse> {
        let (word, line) = self.word_at(&params.text_document_position_params)?;
        if is_ref_call(&line, &word) {
            if let Some(path) = self.index.models.get(&word) {
                return Some(GotoDefinitionResponse::Scalar(Location {
                    uri: Url::from_file_path(path).ok()?,
                    range: Range::default(),
                }));
            }
        }
        let locations: Vec<Location> =
            self.index.resolve(&word).into_iter().filter_map(|d| self.location(d)).collect();
        (!locations.is_empty()).then_some(GotoDefinitionResponse::Array(locations))
    }

    fn hover(&mut self, params: HoverParams) -> Option<Hover> {
        let (word, _) = self.word_at(&params.text_document_position_params)?;
        let base = self.index.base_name(&word).to_string();
        let candidates = self.index.dispatch_candidates(&base);
        let defs = self.index.resolve(&word);
        let primary = *defs.first()?;
        let mut md = String::new();

        let shown = self.index.macros.get(&word).and_then(|v| v.first()).unwrap_or(primary);
        md.push_str(&format!("```jinja\n{}\n```\n", shown.header));
        if let Some(doc) = &shown.doc {
            md.push_str(&format!("{doc}\n\n"));
        }
        md.push_str(&format!(
            "`{}:{}`{}\n",
            self.display_path(&shown.path),
            self.line_of(shown),
            shown.package.as_ref().map(|p| format!(" · package `{p}`")).unwrap_or_default(),
        ));

        if !candidates.is_empty() {
            let runs = &candidates[0];
            let chain: Vec<String> = self
                .index
                .chain
                .iter()
                .map(|a| {
                    let name = format!("{a}__{base}");
                    if a == &runs.0 {
                        format!("**{name}** ✓")
                    } else if candidates.iter().any(|(c, _)| c == a) {
                        name
                    } else {
                        format!("~~{name}~~")
                    }
                })
                .collect();
            md.push_str(&format!("\n**dispatch** `{base}`: {}\n", chain.join(" → ")));
            let def = runs.1;
            if def.name != word || self.index.macros.get(&word).is_none() {
                md.push_str(&format!(
                    "\nRuns for `{}`: `{}` (`{}:{}`)\n```jinja\n{}\n```\n",
                    self.index.chain.first().map(String::as_str).unwrap_or("default"),
                    def.name,
                    self.display_path(&def.path),
                    self.line_of(def),
                    truncate_lines(&def.source, HOVER_SOURCE_LINES),
                ));
            }
        } else if shown.kind != Kind::Macro || shown.name == word {
            md.push_str(&format!("\n```jinja\n{}\n```\n", truncate_lines(&shown.source, HOVER_SOURCE_LINES)));
        }

        Some(Hover {
            contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: md }),
            range: None,
        })
    }

    fn references(&mut self, params: ReferenceParams) -> Option<Vec<Location>> {
        let (word, _) = self.word_at(&params.text_document_position)?;
        let base = self.index.base_name(&word).to_string();
        let mut names = vec![word.clone()];
        if base != word {
            names.push(base);
        }
        let re = regex::Regex::new(&format!(r"\b(?:{})\b", names.iter().map(|n| regex::escape(n)).collect::<Vec<_>>().join("|"))).ok()?;

        let mut out = Vec::new();
        let mut paths: Vec<&PathBuf> = self.index.files.keys().collect();
        paths.sort();
        for path in paths {
            let Some(text) = self.text(path) else { continue };
            let Ok(uri) = Url::from_file_path(path) else { continue };
            for m in re.find_iter(text) {
                out.push(Location {
                    uri: uri.clone(),
                    range: Range { start: offset_to_position(text, m.start()), end: offset_to_position(text, m.end()) },
                });
            }
        }
        Some(out)
    }

    fn document_symbols(&mut self, params: DocumentSymbolParams) -> Option<DocumentSymbolResponse> {
        let path = params.text_document.uri.to_file_path().ok()?;
        let text = self.text(&path)?;
        #[allow(deprecated)]
        let symbols = index::parse_defs(&path, text, None)
            .into_iter()
            .map(|d| DocumentSymbol {
                name: d.name.clone(),
                detail: Some(d.header.clone()),
                kind: symbol_kind(d.kind),
                tags: None,
                deprecated: None,
                range: Range { start: offset_to_position(text, d.def_start), end: offset_to_position(text, d.def_end) },
                selection_range: Range {
                    start: offset_to_position(text, d.name_start),
                    end: offset_to_position(text, d.name_end),
                },
                children: None,
            })
            .collect();
        Some(DocumentSymbolResponse::Nested(symbols))
    }

    fn workspace_symbols(&mut self, params: WorkspaceSymbolParams) -> Option<WorkspaceSymbolResponse> {
        let query = params.query.to_lowercase();
        let mut defs: Vec<&MacroDef> = self
            .index
            .macros
            .values()
            .flatten()
            .filter(|d| fuzzy_match(&d.name.to_lowercase(), &query))
            .collect();
        defs.sort_by_key(|d| (d.package.is_some(), d.name.len(), d.name.clone()));
        #[allow(deprecated)]
        let symbols = defs
            .into_iter()
            .take(300)
            .filter_map(|d| {
                Some(SymbolInformation {
                    name: d.name.clone(),
                    kind: symbol_kind(d.kind),
                    tags: None,
                    deprecated: None,
                    location: self.location(d)?,
                    container_name: d.package.clone(),
                })
            })
            .collect();
        Some(WorkspaceSymbolResponse::Flat(symbols))
    }

    fn completion(&mut self, _params: CompletionParams) -> Option<CompletionResponse> {
        let items = self
            .index
            .macros
            .iter()
            .filter_map(|(name, defs)| {
                let d = defs.iter().find(|d| d.kind == Kind::Macro)?;
                Some(CompletionItem {
                    label: name.clone(),
                    kind: Some(CompletionItemKind::FUNCTION),
                    detail: Some(d.header.clone()),
                    documentation: d.doc.clone().map(Documentation::String),
                    // Workspace macros sort before package macros.
                    sort_text: Some(format!("{}{name}", if d.package.is_some() { 1 } else { 0 })),
                    ..Default::default()
                })
            })
            .collect();
        Some(CompletionResponse::Array(items))
    }
}

fn symbol_kind(kind: Kind) -> SymbolKind {
    match kind {
        Kind::Macro => SymbolKind::FUNCTION,
        Kind::Materialization => SymbolKind::CLASS,
        Kind::Test => SymbolKind::METHOD,
    }
}

fn is_ref_call(line: &str, word: &str) -> bool {
    regex::Regex::new(&format!(r#"ref\(\s*(?:['"][^'"]*['"]\s*,\s*)?['"]{}['"]"#, regex::escape(word)))
        .map(|re| re.is_match(line))
        .unwrap_or(false)
}

/// Substring match, or word-initials match on `_`-separated words, so `ctas`
/// finds `create_table_as` and `gcir` finds `get_columns_in_relation`.
fn fuzzy_match(name: &str, query: &str) -> bool {
    if query.is_empty() || name.contains(query) {
        return true;
    }
    let words: Vec<&str> = name.split('_').filter(|w| !w.is_empty()).collect();
    let query: String = query.chars().filter(|c| *c != '_').collect();
    segments_match(&words, &query)
}

fn segments_match(words: &[&str], query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let Some((word, rest)) = words.split_first() else { return false };
    (1..=query.len().min(word.len()))
        .rev()
        .any(|k| query.is_char_boundary(k) && word.starts_with(&query[..k]) && segments_match(rest, &query[k..]))
        || segments_match(rest, query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matches_word_initials_not_scattered_letters() {
        assert!(fuzzy_match("risingwave__create_table_as", "ctas"));
        assert!(fuzzy_match("get_columns_in_relation", "gcir"));
        assert!(fuzzy_match("get_columns_in_relation", "columns"));
        assert!(!fuzzy_match("append_incremental_source", "ctas"));
    }

    #[test]
    fn positions_round_trip_utf16() {
        let text = "ab\n→x\n";
        let pos = offset_to_position(text, text.find('x').unwrap());
        assert_eq!((pos.line, pos.character), (1, 1));
        assert_eq!(position_to_offset(text, pos), text.find('x'));
    }
}

fn truncate_lines(s: &str, max: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    if lines.len() <= max {
        s.to_string()
    } else {
        format!("{}\n{{# … {} more lines #}}", lines[..max].join("\n"), lines.len() - max)
    }
}

fn offset_to_position(text: &str, offset: usize) -> Position {
    let offset = offset.min(text.len());
    let line_start = text[..offset].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line = text[..line_start].matches('\n').count() as u32;
    let character = text[line_start..offset].encode_utf16().count() as u32;
    Position { line, character }
}

fn position_to_offset(text: &str, pos: Position) -> Option<usize> {
    let mut line_start = 0;
    for _ in 0..pos.line {
        line_start += text[line_start..].find('\n')? + 1;
    }
    let line_end = text[line_start..].find('\n').map(|i| line_start + i).unwrap_or(text.len());
    let mut units = 0;
    for (i, c) in text[line_start..line_end].char_indices() {
        if units >= pos.character {
            return Some(line_start + i);
        }
        units += c.len_utf16() as u32;
    }
    Some(line_end)
}

fn cast<R>(req: Request) -> Result<(RequestId, R::Params), Request>
where
    R: lsp_types::request::Request,
    R::Params: serde::de::DeserializeOwned,
{
    match req.extract(R::METHOD) {
        Ok(v) => Ok(v),
        Err(ExtractError::MethodMismatch(req)) => Err(req),
        Err(ExtractError::JsonError { method, error }) => {
            eprintln!("dbt-sql-lsp: bad params for {method}: {error}");
            Err(Request { id: RequestId::from(0), method, params: serde_json::Value::Null })
        }
    }
}

fn ok<T: serde::Serialize>(id: RequestId, result: T) -> Response {
    Response::new_ok(id, result)
}
