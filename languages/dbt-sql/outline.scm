(statement
  (tag_name) @context
  . [
    (identifier) @name
    (call function: (identifier) @name)
  ]
  (#any-of? @context "macro" "materialization" "test" "snapshot")) @item
