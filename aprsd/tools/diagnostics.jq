def diagnostics:
  [.[] | select(.reason == "compiler-message") | .message
      | select(.level == "warning" or .level == "error")
      | (.spans[] | select(.is_primary)) as $primary
      | {level, code: .code.code, message: .message,
         file: $primary.file_name, line: $primary.line_start,
         col: $primary.column_start,
         src: ($primary.text[0].text // null),
         fix: ([.children[] | (.spans // [])[]
                | .suggested_replacement // empty] | .[0] // null)}]
  | unique;

def unused_dependencies:
  [.[] | select(.reason == "machete" and .status != 0)
      | {level: "error", code: "machete", message: .output, file: "Cargo.toml"}];

def machete_record:
  {reason: "machete", status: $status, output: $output};
