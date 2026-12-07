/**
 * Tree-sitter grammar for dbt-flavoured Jinja over SQL.
 *
 * Everything outside `{{ }}`, `{% %}` and `{# #}` is a `content` node, which
 * the Zed language injects as SQL. Tag internals are parsed as a flat stream of
 * tokens with balanced brackets: enough for good highlighting, and tolerant of
 * any expression Jinja accepts.
 */

const KEYWORDS = [
  'and', 'or', 'not', 'in', 'is', 'if', 'else', 'as',
  'import', 'from', 'with', 'recursive',
];
const CONSTANTS = ['true', 'false', 'none', 'True', 'False', 'None'];

module.exports = grammar({
  name: 'dbt_jinja',

  externals: $ => [$.content, $._error_sentinel],

  extras: _ => [/\s/],

  word: $ => $.identifier,

  rules: {
    source_file: $ => repeat(choice($.content, $.comment, $.expression, $.statement)),

    comment: _ => token(seq('{#', /[^#]*#+([^}#][^#]*#+)*/, '}')),

    expression: $ => seq(
      choice('{{', '{{-', '{{+'),
      repeat($._token),
      choice('}}', '-}}', '+}}'),
    ),

    statement: $ => seq(
      choice('{%', '{%-', '{%+'),
      $.tag_name,
      repeat($._token),
      choice('%}', '-%}', '+%}'),
    ),

    // Keywords like `if`, `else` and `for` are both tag names and expression
    // keywords, so the tag name accepts them explicitly.
    tag_name: $ => choice($.identifier, ...KEYWORDS),

    _token: $ => choice(
      $.call,
      $.identifier,
      $.string,
      $.number,
      $.operator,
      $.paren_group,
      $.bracket_group,
      $.brace_group,
      ...KEYWORDS,
      ...CONSTANTS,
      '.', ',', ':', '|', '=', '~',
    ),

    // `name(args)`: the paren must touch the name, so `x = (y)` is not a call.
    call: $ => prec(1, seq(field('function', $.identifier), $.arguments)),
    arguments: $ => seq(token.immediate('('), repeat($._argument), ')'),
    _argument: $ => choice($.keyword_argument, $._token),
    keyword_argument: $ => prec(1, seq(field('name', $.identifier), '=')),

    paren_group: $ => seq('(', repeat($._argument), ')'),
    bracket_group: $ => seq('[', repeat($._token), ']'),
    brace_group: $ => seq('{', repeat($._token), '}'),

    operator: _ => token(choice(
      '==', '!=', '<=', '>=', '<', '>', '+', '-', '*', '**', '/', '//', '%',
    )),

    string: _ => token(choice(
      seq("'", /([^'\\]|\\(.|\n))*/, "'"),
      seq('"', /([^"\\]|\\(.|\n))*/, '"'),
    )),

    number: _ => /\d+(\.\d+)?/,

    identifier: _ => /[A-Za-z_][A-Za-z0-9_]*/,
  },
});
