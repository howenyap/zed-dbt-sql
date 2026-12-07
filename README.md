# zed-dbt-sql

Zed support for reviewing dbt adapter macros (built for dbt-risingwave).

- **Grammar** (`grammar/`): tree-sitter grammar for Jinja tags over SQL. Text
  outside `{{ }}`, `{% %}` and `{# #}` is injected as SQL (combined), so both
  layers highlight. Keywords are matched as whole words only.
- **Language** (`languages/dbt-sql/`): `dbt SQL`, with highlights, brackets
  and an outline of macros. It claims no file suffixes; map files to it with
  `file_types`.
- **Language server** (`lsp/`, binary `dbt-sql-lsp`): go to definition, hover,
  references, document/workspace symbols and completion for macros. Resolves
  `adapter.dispatch` the way dbt does for the detected adapter, e.g.
  `risingwave -> postgres -> default`, and hover shows which implementation
  runs, with its source.

## Install

```sh
git clone https://github.com/howenyap/zed-dbt-sql
cd zed-dbt-sql
cargo install --path lsp          # puts dbt-sql-lsp in ~/.cargo/bin
```

In Zed: `zed: install dev extension` and pick the cloned directory. Then in settings:

```jsonc
"file_types": {
  "dbt SQL": ["**/macros/**/*.sql", "**/models/**/*.sql", "**/tests/**/*.sql",
              "**/snapshots/**/*.sql", "**/analyses/**/*.sql"]
}
```

dbt-core's own macros (`default__*`) and installed adapters (`postgres__*`) are
indexed when the server can find them: a `.venv`/`venv`/`.tox` env in the
worktree, `$VIRTUAL_ENV`, or `python3`. To point it somewhere explicitly:

```jsonc
"lsp": {
  "dbt-sql-lsp": {
    "initialization_options": {
      "python": "/path/to/venv/bin/python",
      "adapterChain": ["risingwave", "postgres", "default"],
      "packagePaths": ["/path/to/extra/macros"]
    }
  }
}
```

## Changing the grammar

Zed fetches the grammar from GitHub at `rev` in `extension.toml`, so a grammar
change has to be committed and pushed before Zed can build it:

```sh
cd grammar && npx tree-sitter-cli@0.25.10 generate --abi 14
git commit -am "grammar: ..." && sed -i '' "s/^rev = .*/rev = \"$(git rev-parse HEAD)\"/" ../extension.toml
git commit -am "Pin grammar rev" && git push
```

then `zed: rebuild dev extension`.
