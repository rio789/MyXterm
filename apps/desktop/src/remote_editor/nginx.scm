(comment) @comment
[(keyword) "location" "if" "map"] @keyword

[(quoted_string_literal) (string_literal) (file) (mask) (location_route)] @string
[(numeric_literal) (time) (size) (cpumask)] @number
[(boolean) (auto) (constant) (level) (connection_method)] @constant
[(variable) (var)] @variable.special

[(location_modifier) "="] @operator
["{" "}"] @punctuation.bracket
";" @punctuation.delimiter
