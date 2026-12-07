; All text outside Jinja tags is parsed together as one SQL document.
((content) @injection.content
  (#set! injection.language "SQL")
  (#set! injection.combined))
