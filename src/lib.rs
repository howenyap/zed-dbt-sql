use zed_extension_api::{self as zed, serde_json, settings::LspSettings, LanguageServerId, Result};

struct DbtSql;

impl zed::Extension for DbtSql {
    fn new() -> Self {
        DbtSql
    }

    /// Runs `dbt-sql-lsp` from `lsp.dbt-sql-lsp.binary.path`, or from `PATH`.
    fn language_server_command(
        &mut self,
        id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let binary = LspSettings::for_worktree(id.as_ref(), worktree)
            .ok()
            .and_then(|s| s.binary);
        let command = binary
            .as_ref()
            .and_then(|b| b.path.clone())
            .or_else(|| worktree.which("dbt-sql-lsp"))
            .ok_or_else(|| {
                "dbt-sql-lsp is not on PATH. Run `cargo install --path lsp` in the zed-dbt-sql repo, \
                 or set lsp.dbt-sql-lsp.binary.path in Zed settings."
                    .to_string()
            })?;
        Ok(zed::Command {
            command,
            args: binary.and_then(|b| b.arguments).unwrap_or_default(),
            env: worktree.shell_env(),
        })
    }

    /// Passes `lsp.dbt-sql-lsp.initialization_options` through (adapter,
    /// adapterChain, packagePaths, python).
    fn language_server_initialization_options(
        &mut self,
        id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<Option<serde_json::Value>> {
        Ok(LspSettings::for_worktree(id.as_ref(), worktree)
            .ok()
            .and_then(|s| s.initialization_options))
    }
}

zed::register_extension!(DbtSql);
