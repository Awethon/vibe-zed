(comment) @comment

[
  (string)
  (multiline_string)
] @string

(number) @number

[
  (true)
  (false)
  (null)
] @keyword

[
  "include"
  "required"
  "url"
  "file"
  "classpath"
] @keyword

(field
  key: (path) @property.key)

(field
  key: (path) @property
  value: (value (object)))

(field
  operator: _ @operator)

(substitution
  path: (path) @constant)

(substitution
  [
    "${"
    "${?"
    "}"
  ] @punctuation.special)

[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket

[
  ","
  "."
] @punctuation.delimiter
