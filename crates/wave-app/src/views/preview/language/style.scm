; What SCSS and Less have in common with CSS, coloured as GPUI Kit colours CSS.
[(comment) (js_comment)] @comment

[(tag_name) (nesting_selector) (universal_selector)] @tag

["~" ">" "+" "-" "*" "/" "=" "^=" "|=" "~=" "$=" "*=" "==" "!=" "<" "<=" ">="] @operator
["and" "or" "not" "only"] @operator

(attribute_selector (plain_value) @string)
(pseudo_element_selector (tag_name) @attribute)
(pseudo_class_selector (class_name) @attribute)

[(class_name) (id_name) (namespace_name) (property_name) (feature_name)] @property
(attribute_name) @attribute
(function_name) @function

((property_name) @variable (#match? @variable "^--"))
((plain_value) @variable (#match? @variable "^--"))

["@media" "@import" "@charset" "@namespace" "@supports" "@keyframes"] @keyword
[(at_keyword) (to) (from) (important)] @keyword

(string_value) @string
(color_value) @string.special
[(integer_value) (float_value)] @number
(unit) @type
["#" "," ":"] @punctuation.delimiter

(variable) @variable
