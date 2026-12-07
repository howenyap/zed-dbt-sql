; General captures first; later patterns override earlier ones.

(identifier) @variable

(comment) @comment

(string) @string

(number) @number

(operator) @operator

["|" "=" "~"] @operator

["," "." ":"] @punctuation.delimiter

["(" ")" "[" "]" "{" "}"] @punctuation.bracket

[
  "{{" "{{-" "{{+" "}}" "-}}" "+}}"
  "{%" "{%-" "{%+" "%}" "-%}" "+%}"
] @punctuation.special

["and" "or" "not" "in" "is" "if" "else" "as" "import" "from" "with" "recursive"] @keyword

["true" "false" "True" "False"] @boolean

["none" "None"] @constant.builtin

((identifier) @variable.special
  (#any-of? @variable.special
    "adapter" "api" "builtins" "caller" "config" "context" "dbt" "exceptions"
    "flags" "graph" "invocation_id" "loop" "model" "modules" "return" "run_started_at"
    "schemas" "target" "this" "var" "env_var" "ref" "source" "log" "print"
    "execute" "statement" "load_result" "run_query" "sql" "compiled_code" "relation"))

; Attribute access: `relation.schema`.
("." . (identifier) @property)

; Calls: `foo(...)`, `a.b.foo(...)` and filters `x | foo`.
(call
  function: (identifier) @function)

("|" . (identifier) @function)

; Keyword arguments: `foo(bar=1)`.
(keyword_argument
  name: (identifier) @variable.parameter)

; Tag names: `{% macro %}`, `{% if %}`, `{% endfor %}`.
(tag_name) @keyword

; Definitions: `{% macro name(...) %}`, `{% materialization name, ... %}`.
(statement
  (tag_name) @_tag
  . [
    (identifier) @function.definition
    (call function: (identifier) @function.definition)
  ]
  (#any-of? @_tag "macro" "materialization" "test" "call" "snapshot"))

(statement
  (tag_name) @_tag
  . (identifier) @variable
  (#eq? @_tag "set"))
