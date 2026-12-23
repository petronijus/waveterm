
[
  "@at-root" "@debug" "@each" "@else" "@error" "@extend" "@for" "@forward" "@function" "@if" "@include" "@mixin"
  "@return" "@use" "@warn" "@while" "from" "through" "in" "if"
] @keyword

(mixin_statement name: (identifier) @function)
(function_statement name: (identifier) @function)
(include_statement (identifier) @function)
(parameter) @variable
(argument (plain_value) @string)
(placeholder) @property
["#{" "}"] @punctuation.special
