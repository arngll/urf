# diagnostics.jq — compiler, clippy, rustdoc, rustfmt and cargo-machete
# findings as one list of {level, code, message, file, ...}.  The input
# is cargo's JSON messages, slurped with the records that the callers
# append.  tools/check.sh, tools/lint.sh and tools/test-report.jq use it.
#
# A record may have a `root`, the workspace-relative directory of a
# separate cargo workspace (a fuzz/ workspace).  Its files are then named
# relative to this workspace.

def diagnostics:
  [.[] | select(.reason == "compiler-message")
      | (.root // "") as $root
      | .message
      | select(.level == "warning" or .level == "error")
      | (.spans[] | select(.is_primary)) as $primary
      | {level, code: .code.code, message: .message,
         file: ($root + $primary.file_name), line: $primary.line_start,
         col: $primary.column_start,
         src: ($primary.text[0].text // null),
         fix: ([.children[] | (.spans // [])[]
                | .suggested_replacement // empty] | .[0] // null)}]
  | unique;

# The exit of a cargo process: {reason: "process", tool, status, stderr,
# root}.  A nonzero status is a finding of its own only when the run
# reported no error to explain it, as when cargo rejects a manifest or
# -p names a package that is not in the workspace.
def process_record:
  {reason: "process", tool: $tool, status: $status, stderr: $stderr, root: $root};

def failed_processes:
  [.[] | select(.reason == "process" and .status != 0)
      | {level: "error", code: .tool,
         message: (.stderr | split("\n") | map(select(length > 0)) | .[-5:] | join("\n")),
         file: (if .root == "" then "Cargo.toml" else .root + "Cargo.toml" end)}];

def findings:
  diagnostics as $d
  | $d + (if any($d[]; .level == "error") then [] else failed_processes end);

def unused_dependencies:
  [.[] | select(.reason == "machete" and .status != 0)
      | {level: "error", code: "machete", message: .output, file: "Cargo.toml"}];

def machete_record:
  {reason: "machete", status: $status, output: $output};

def unformatted_files:
  [.[] | select(.reason == "rustfmt" and .status != 0)
      | .root as $root | .output | split("\n")[] | select(length > 0)
      | {level: "error", code: "rustfmt", message: "not formatted as rustfmt formats it",
         file: ltrimstr($root)}];

def rustfmt_record:
  {reason: "rustfmt", status: $status, output: $output, root: $root};

# The result for a list of findings: the list itself, with exit status 2,
# when it is not empty, and {ok: true, diagnostics: 0} otherwise.
def verdict:
  if length > 0 then ., ("" | halt_error(2))
  else {ok: true, diagnostics: 0} end;
