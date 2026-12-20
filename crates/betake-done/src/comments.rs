use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use crate::done::{DoneError, entries, git};
use crate::posix_path::{file_name, suffix};

const EXCLUDED_DIRECTORIES: &[&str] = &[
    "fixtures/",
    "boundary/",
    "licenses/",
    "engine/firefox/patches/",
];
const EXCLUDED_FILES: &[&str] = &[
    "src/betake/readability.js",
    "src/betake/firefox_experiment/aria.js",
    "Cargo.lock",
    "tailnet/go.mod",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    Rust,
    Go,
    JavaScript,
    Nix,
    Shell,
    Just,
    Toml,
    Yaml,
    Css,
    Html,
    EditorConfig,
}

fn language(name: &str) -> Option<Language> {
    match file_name(name) {
        "Justfile" | "justfile" => return Some(Language::Just),
        ".envrc" | "mozconfig" => return Some(Language::Shell),
        base if base.starts_with("mozconfig.") => return Some(Language::Shell),
        ".editorconfig" => return Some(Language::EditorConfig),
        _ => {}
    }
    match suffix(name) {
        ".rs" => Some(Language::Rust),
        ".go" => Some(Language::Go),
        ".js" | ".mjs" | ".cjs" | ".ts" => Some(Language::JavaScript),
        ".nix" => Some(Language::Nix),
        ".sh" => Some(Language::Shell),
        ".toml" => Some(Language::Toml),
        ".yml" | ".yaml" => Some(Language::Yaml),
        ".css" => Some(Language::Css),
        ".html" => Some(Language::Html),
        _ => None,
    }
}

pub fn check(root: &Path) -> Result<Vec<String>, DoneError> {
    let files = git(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let mut problems = Vec::new();
    for name in entries(&files) {
        if EXCLUDED_DIRECTORIES.iter().any(|dir| name.starts_with(dir))
            || EXCLUDED_FILES.contains(&name.as_str())
        {
            continue;
        }
        let path = root.join(&name);
        let unreadable = |source| DoneError::ReadSource {
            path: path.clone(),
            source,
        };
        let metadata = match path.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            result => result.map_err(unreadable)?,
        };
        let language = language(&name);
        if !metadata.is_file() || (language.is_none() && metadata.permissions().mode() & 0o111 == 0)
        {
            continue;
        }
        let source = fs::read(&path).map_err(unreadable)?;
        let Some(language) =
            language.or_else(|| source.starts_with(b"#!").then_some(Language::Shell))
        else {
            continue;
        };
        for line in comments(language, &source) {
            problems.push(format!("{name}:{line}: comment is disallowed; express intent in code, names, types, or tests (see commit messages for history)"));
        }
    }
    Ok(problems)
}

fn comments(language: Language, source: &[u8]) -> Vec<usize> {
    let mut scan = Scanner {
        rest: source,
        line: 1,
        found: Vec::new(),
    };
    if matches!(
        language,
        Language::Shell | Language::Just | Language::JavaScript | Language::Nix
    ) && scan.take(b"#!")
    {
        scan.skip_line();
    }
    match language {
        Language::Rust | Language::Go | Language::Css => scan.c_style(language),
        Language::JavaScript => scan.javascript(),
        Language::Nix => scan.nix(),
        Language::Shell | Language::Just => scan.shell(language == Language::Just),
        Language::Toml => scan.toml(),
        Language::Yaml => scan.yaml(),
        Language::Html => scan.html(),
        Language::EditorConfig => {
            for (index, line) in source.split(|&byte| byte == b'\n').enumerate() {
                if matches!(line.trim_ascii_start().first(), Some(b'#' | b';')) {
                    scan.found.push(index + 1);
                }
            }
        }
    }
    scan.found
}

struct Scanner<'a> {
    rest: &'a [u8],
    line: usize,
    found: Vec<usize>,
}

impl Scanner<'_> {
    fn next(&mut self) -> Option<u8> {
        let (&byte, rest) = self.rest.split_first()?;
        self.rest = rest;
        self.line += usize::from(byte == b'\n');
        Some(byte)
    }

    fn take(&mut self, token: &[u8]) -> bool {
        if let Some(tail) = self.rest.strip_prefix(token) {
            self.rest = tail;
            return true;
        }
        false
    }

    fn skip_line(&mut self) {
        while let Some(byte) = self.next() {
            if byte == b'\n' {
                break;
            }
        }
    }

    fn report(&mut self) {
        if self.found.last() != Some(&self.line) {
            self.found.push(self.line);
        }
    }

    fn line_comment(&mut self) {
        self.report();
        self.skip_line();
    }

    fn block_comment(&mut self, nested: bool) {
        self.report();
        let mut depth = 1;
        while let Some(byte) = self.next() {
            if byte == b'*' && self.take(b"/") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            } else if nested && byte == b'/' && self.take(b"*") {
                depth += 1;
            }
        }
    }

    fn quoted(&mut self, quote: u8, escapes: bool) {
        while let Some(byte) = self.next() {
            if byte == quote {
                break;
            }
            if byte == b'\\' && escapes {
                self.next();
            }
        }
    }

    fn rust_raw_string(&mut self) {
        let count = self.rest.iter().take_while(|&&byte| byte == b'#').count();
        let (hashes, tail) = self.rest.split_at(count);
        if let Some(content) = tail.strip_prefix(b"\"") {
            self.rest = content;
            while let Some(byte) = self.next() {
                if byte == b'"' && self.take(hashes) {
                    break;
                }
            }
        }
    }

    fn rust_char(&self) -> bool {
        if self.rest.starts_with(b"\\") {
            return true;
        }
        self.rest.first().is_some_and(|byte| {
            let width = byte.leading_ones().max(1) as usize;
            self.rest.get(width) == Some(&b'\'')
        })
    }

    fn c_style(&mut self, language: Language) {
        let rust = language == Language::Rust;
        let go = language == Language::Go;
        while let Some(byte) = self.next() {
            match byte {
                b'/' if self.take(b"*") => self.block_comment(rust),
                b'/' if language != Language::Css && self.take(b"/") => {
                    if go && self.rest.starts_with(b"go:") {
                        self.skip_line();
                    } else {
                        self.line_comment();
                    }
                }
                b'r' if rust => self.rust_raw_string(),
                b'\'' if rust && !self.rust_char() => {}
                b'\'' | b'"' => self.quoted(byte, true),
                b'`' if go => self.quoted(byte, false),
                b'\\' if language == Language::Css => {
                    self.next();
                }
                _ => {}
            }
        }
    }

    fn js_regex(&mut self) {
        let mut class = false;
        while let Some(byte) = self.next() {
            match byte {
                b'\\' => {
                    self.next();
                }
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => break,
                b'\n' => break,
                _ => {}
            }
        }
    }

    fn javascript(&mut self) {
        use JsContext::{AfterParen, Control, Member, Operand, Statement, Value};

        let mut context = Statement;
        let mut parens = Vec::new();
        let mut braces = Vec::new();
        while let Some(&byte) = self.rest.first() {
            let start = self.rest;
            self.next();
            context = match byte {
                b'/' if self.take(b"/") => {
                    self.line_comment();
                    continue;
                }
                b'/' if self.take(b"*") => {
                    self.block_comment(false);
                    continue;
                }
                b'/' if matches!(context, Statement | Operand) => {
                    self.js_regex();
                    Value
                }
                b'\'' | b'"' => {
                    self.quoted(byte, true);
                    Value
                }
                b'`' => self.js_template(&mut braces),
                b'{' => {
                    braces.push(if matches!(context, Statement | AfterParen) {
                        JsBrace::Block
                    } else {
                        JsBrace::Object
                    });
                    Statement
                }
                b'}' => match braces.pop() {
                    Some(JsBrace::Template) => self.js_template(&mut braces),
                    Some(JsBrace::Object) => Value,
                    Some(JsBrace::Block) | None => Statement,
                },
                b'(' => {
                    parens.push(context == Control);
                    Operand
                }
                b')' if parens.pop() == Some(true) => Statement,
                b')' => AfterParen,
                b'+' | b'-' if self.take(&[byte]) => context,
                b';' => Statement,
                b']' => Value,
                b'.' => Member,
                c if c.is_ascii_whitespace() => continue,
                c if js_word(c) => {
                    while self.rest.first().is_some_and(|&c| js_word(c)) {
                        self.next();
                    }
                    match &start[..start.len() - self.rest.len()] {
                        _ if context == Member => Value,
                        b"if" | b"while" | b"for" | b"with" | b"switch" | b"catch" => Control,
                        b"else" | b"do" | b"try" | b"finally" => Statement,
                        b"return" | b"throw" | b"case" | b"delete" | b"void" | b"typeof"
                        | b"yield" | b"await" | b"in" | b"instanceof" | b"new" => Operand,
                        _ => Value,
                    }
                }
                _ => Operand,
            };
        }
    }

    fn js_template(&mut self, braces: &mut Vec<JsBrace>) -> JsContext {
        if self.interpolated(Quote::Template) {
            braces.push(JsBrace::Template);
            JsContext::Operand
        } else {
            JsContext::Value
        }
    }

    fn nix(&mut self) {
        let mut braces = Vec::new();
        while let Some(byte) = self.next() {
            let quote = match byte {
                b'#' => {
                    self.line_comment();
                    continue;
                }
                b'/' if self.take(b"*") => {
                    self.block_comment(false);
                    continue;
                }
                b'"' => Quote::Nix,
                b'\'' if self.take(b"'") => Quote::Indented,
                b'{' => {
                    braces.push(None);
                    continue;
                }
                b'}' => {
                    let Some(Some(quote)) = braces.pop() else {
                        continue;
                    };
                    quote
                }
                _ => continue,
            };
            if self.interpolated(quote) {
                braces.push(Some(quote));
            }
        }
    }

    fn interpolated(&mut self, quote: Quote) -> bool {
        while let Some(byte) = self.next() {
            match byte {
                b'\\' if quote != Quote::Indented => {
                    self.next();
                }
                b'`' if quote == Quote::Template => break,
                b'"' if quote == Quote::Nix => break,
                b'\'' if quote == Quote::Indented && self.take(b"'") => {
                    if self.take(b"\\") {
                        self.next();
                    } else if !self.take(b"'") && !self.take(b"$") {
                        break;
                    }
                }
                b'$' if quote != Quote::Template && self.take(b"$") => {}
                b'$' if self.take(b"{") => return true,
                _ => {}
            }
        }
        false
    }

    fn shell(&mut self, just: bool) {
        let mut word_start = true;
        let mut line_start = true;
        let mut indented_recipe = false;
        let mut closing = Vec::new();
        let mut double = false;
        while let Some(byte) = self.next() {
            if line_start {
                indented_recipe = just && matches!(byte, b' ' | b'\t');
                line_start = false;
            }
            if byte == b'\n' {
                line_start = true;
                indented_recipe = false;
            }
            if byte == b'\\' {
                if self.next() == Some(b'\n') {
                    line_start = true;
                    indented_recipe = false;
                }
                word_start = false;
                continue;
            }
            if byte == b'"' {
                double = !double;
                word_start = false;
                continue;
            }
            if byte == b'$' && self.take(b"{") {
                closing.push((b'}', double));
                double = false;
            } else if byte == b'$' && self.take(b"(") {
                closing.push((b')', double));
                double = false;
            } else if double {
                continue;
            } else if just && byte == b'{' && self.take(b"{") {
                closing.push((b'}', false));
            } else if matches!(byte, b'\'' | b'`') {
                self.quoted(byte, false);
            } else if byte == b'(' && matches!(closing.last(), Some((b')', _))) {
                closing.push((b')', false));
            } else if let Some(&(end, outer)) = closing.last()
                && byte == end
            {
                closing.pop();
                double = outer;
            } else if byte == b'#'
                && ((just && !indented_recipe) || word_start)
                && !matches!(closing.last(), Some((b'}', _)))
            {
                self.line_comment();
                word_start = true;
                line_start = true;
                indented_recipe = false;
                continue;
            }
            word_start = byte.is_ascii_whitespace() || b";|&()<>".contains(&byte);
        }
    }

    fn toml(&mut self) {
        while let Some(byte) = self.next() {
            match byte {
                b'#' => self.line_comment(),
                b'\'' | b'"' if self.take(&[byte, byte]) => {
                    while let Some(inner) = self.next() {
                        if inner == byte && self.take(&[byte, byte]) {
                            self.take(&[byte]);
                            self.take(&[byte]);
                            break;
                        }
                        if inner == b'\\' && byte == b'"' {
                            self.next();
                        }
                    }
                }
                b'\'' | b'"' => self.quoted(byte, byte == b'"'),
                _ => {}
            }
        }
    }

    fn yaml(&mut self) {
        let mut block = None;
        let mut quote = None;
        for (index, line) in self.rest.split(|&byte| byte == b'\n').enumerate() {
            let content = line.trim_ascii_start();
            let indent = line.len() - content.len();
            if content.is_empty() {
                continue;
            }
            if let Some((minimum, infer)) = block
                && indent >= minimum
            {
                if infer {
                    block = Some((indent, false));
                }
                continue;
            }
            block = None;
            let mut cursor = 0;
            while let Some(&byte) = content.get(cursor) {
                let position = cursor;
                cursor += 1;
                if let Some(delimiter) = quote {
                    if byte == b'\\' && delimiter == b'"' {
                        cursor += 1;
                    } else if byte == delimiter {
                        if byte == b'\'' && content.get(cursor) == Some(&b'\'') {
                            cursor += 1;
                        } else {
                            quote = None;
                        }
                    }
                    continue;
                }
                let prefix = &content[..position];
                let separated = prefix.last().is_none_or(u8::is_ascii_whitespace);
                match byte {
                    b'#' if separated => {
                        self.found.push(index + 1);
                        break;
                    }
                    b'\'' | b'"'
                        if separated || prefix.last().is_some_and(|b| b"[{,:".contains(b)) =>
                    {
                        quote = Some(byte);
                    }
                    b'|' | b'>'
                        if separated
                            && matches!(
                                prefix.trim_ascii_end().last(),
                                None | Some(b':' | b'-')
                            ) =>
                    {
                        let modifiers = &content[cursor..];
                        let count = modifiers
                            .iter()
                            .take_while(|&&b| b"+-123456789".contains(&b))
                            .count();
                        if modifiers.get(count).is_none_or(u8::is_ascii_whitespace) {
                            let extra = modifiers[..count]
                                .iter()
                                .find(|b| b.is_ascii_digit())
                                .map(|b| usize::from(b - b'0'));
                            block = Some((indent + extra.unwrap_or(1), extra.is_none()));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn html(&mut self) {
        while let Some(byte) = self.next() {
            if byte != b'<' {
                continue;
            }
            if self.take(b"!--") {
                self.report();
                while !self.take(b"-->") && self.next().is_some() {}
            } else if self
                .rest
                .first()
                .is_some_and(|b| b.is_ascii_alphabetic() || b"!/".contains(b))
            {
                while let Some(byte) = self.next() {
                    match byte {
                        b'\'' | b'"' => self.quoted(byte, false),
                        b'>' => break,
                        _ => {}
                    }
                }
            }
        }
    }
}

fn js_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || !byte.is_ascii()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsContext {
    Statement,
    Operand,
    Value,
    Control,
    AfterParen,
    Member,
}

enum JsBrace {
    Block,
    Object,
    Template,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quote {
    Template,
    Nix,
    Indented,
}

#[cfg(test)]
mod tests {
    use super::{Language, comments, language};

    fn check(file: &str, text: &str, lines: &[usize]) {
        assert_eq!(
            lines,
            comments(language(file).unwrap(), text.as_bytes()),
            "{file}: {text}"
        );
    }

    #[test]
    fn rust_attributes_lifetimes_and_literals_are_not_comments() {
        check(
            "file.rs",
            r####"#![forbid(unsafe_code)]
#[path = "a//b"] mod m;
fn f<'a>(x: &'a str) { let _ = ('/', '\'', '"', '😊', b'"', b'\''); }
let x = (b"\\\"//", c"/*", "//");
let y = (r"//", br#" " // "#, cr##""# /*"##);
let z = r###"
"## // /*
"###; // comment
/// docs
//! docs"####,
            &[8, 9, 10],
        );
    }

    #[test]
    fn nested_rust_block_comments_resume_after_the_outer_close() {
        check(
            "file.rs",
            "/* outer\n /* nested */\n // inner\n */\n/* another */ \"//\"\n// last",
            &[1, 5, 6],
        );
    }

    #[test]
    fn go_compiler_directives_are_not_prose() {
        check(
            "file.go",
            r#"//go:embed path/*
var s = "http://host/\"/*"
var raw = `// /* #`
var r = '"'
// go:embed unrelated
// regular
/* block */
var a = '/' // trailing"#,
            &[5, 6, 7, 8],
        );
    }

    #[test]
    fn javascript_templates_can_contain_code_and_more_templates() {
        for file in ["file.js", "file.mjs", "file.cjs", "file.ts"] {
            check(
                file,
                r#"const x = ` // \` \${ /* ${{a:"}", b: ` /* ${
                 true /* nested */ ? "/*" : '//'
              }`}.b} // `;
              // outside
              const y = ` ${ // inside
              '}' } /* `; /* outside */"#,
                &[2, 4, 5, 6],
            );
        }
    }

    #[test]
    fn javascript_distinguishes_regex_classes_escapes_and_division() {
        check(
            "file.js",
            r#"const url = /https?:\/\/[^/]+[/]*/ig;
if (active) /[/*]/.test(s);
function f() { return /[//]/; }
const n = (sum + 1) / 2 / count; // after division
const x = y / /[//]/.test(z); /* after regex */
const q = y++ / z; // after increment
const s = 'don\'t //';
const r = obj.return / rate; // member
if (active) {} /[/*]/.test(s);
const t = {} / n; // object"#,
            &[4, 5, 6, 8, 10],
        );
    }

    #[test]
    fn nix_interpolations_return_to_their_own_string() {
        check(
            "file.nix",
            r##"{ message = "# /* \${ ${ { value = "x #"; }.value } #";
          script = ''
            # text /* ''' ''${foo} ''\n
            ${ if true /* comment */ then ''# ${x}'' else "/*" }
            # text
          ''; # outside
          a = "${ # inside
            "${x}#" }";
          b = {} // {}; /* outside */
        }"##,
            &[4, 6, 7, 9],
        );
    }

    #[test]
    fn shell_only_starts_comments_at_the_beginning_of_a_word() {
        for file in ["file.sh", ".envrc", "mozconfig"] {
            check(
                file,
                r##"#!/usr/bin/env bash
#!not-a-shebang
echo '# literal' "# ${#var}" $# ${name##*/} ${name:-#} \# ref#tag
echo "$(echo '#')" # trailing
# whole line
echo $(echo value;# nested
)"##,
                &[2, 4, 5, 6],
            );
        }
    }

    #[test]
    fn justfile_skips_strings_and_interpolations() {
        for file in ["Justfile", "justfile"] {
            check(
                file,
                r##"#!/usr/bin/env just
# comment
example:# top-level trailing
  echo "#test" '#test' {{ "a#b" }} {{foo#bar}}
  nix build .#default
  echo $# https://example.com/#frag
  echo `printf '#test'` # trailing"##,
                &[2, 3, 7],
            );
        }
    }

    #[test]
    fn toml_basic_and_literal_strings_may_span_lines() {
        check(
            "file.toml",
            r####"a = "# \" #"
b = '#'
c = """
  # here
  """ # trailing
d = '''
  # there
  '''
e = """a""""" # trailing
# end"####,
            &[5, 9, 10],
        );
    }

    #[test]
    fn yaml_distinguishes_quoted_scalars_blocks_and_anchors_from_comments() {
        for file in ["file.yml", "file.yaml"] {
            check(
                file,
                r##"url: https://example.com/#fragment
quote: ['can''t #', "a \" #", '#']
literal: |-
  # part of a string
  echo "#"
folded: >2+ # trailing
  # still text

# outside
list:
  - |
    # text
  - value # trailing
more: plain#text
long: |
      # text
    # less indentation ends the scalar
"##,
                &[6, 9, 13, 17],
            );
        }
    }

    #[test]
    fn markup_and_stylesheets_have_distinct_delimiters() {
        check(
            "file.css",
            r##"#id { content: "/*"; value: '*/'; }
/* comment */
p { background: url(https://example.com/path); }"##,
            &[2],
        );
        check(
            "file.html",
            r#"<div title="<!-- text -->"># // /*</div>
<!--
continued
-->
<!-- last -->"#,
            &[2, 5],
        );
        check(
            ".editorconfig",
            "[*.rs]\n# forbidden\n; also forbidden",
            &[2, 3],
        );
    }

    #[test]
    fn path_matching_is_specific() {
        assert!(language("engine/playwright/entry.ts") == Some(Language::JavaScript));
        assert!(language("engine/firefox/mozconfig.shippable") == Some(Language::Shell));
        for file in ["fixture.md", "data.json", "patch.diff", "code.rs.txt"] {
            assert!(language(file).is_none());
        }
    }
}
