#include "tree_sitter/parser.h"

#include <stdbool.h>

enum TokenType { CONTENT, ERROR_SENTINEL };

void *tree_sitter_dbt_jinja_external_scanner_create(void) { return NULL; }
void tree_sitter_dbt_jinja_external_scanner_destroy(void *payload) {}
unsigned tree_sitter_dbt_jinja_external_scanner_serialize(void *payload, char *buffer) { return 0; }
void tree_sitter_dbt_jinja_external_scanner_deserialize(void *payload, const char *buffer, unsigned length) {}

static bool is_tag_start(int32_t c) { return c == '{' || c == '%' || c == '#'; }

// Consume raw text up to (not including) the next `{{`, `{%` or `{#`.
bool tree_sitter_dbt_jinja_external_scanner_scan(void *payload, TSLexer *lexer, const bool *valid_symbols) {
  if (valid_symbols[ERROR_SENTINEL] || !valid_symbols[CONTENT]) return false;

  bool has_content = false;
  while (!lexer->eof(lexer)) {
    if (lexer->lookahead == '{') {
      lexer->advance(lexer, false);
      if (!lexer->eof(lexer) && is_tag_start(lexer->lookahead)) break;
    } else {
      lexer->advance(lexer, false);
    }
    has_content = true;
    lexer->mark_end(lexer);
  }

  lexer->result_symbol = CONTENT;
  return has_content;
}
