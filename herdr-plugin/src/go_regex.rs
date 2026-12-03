//! Go's `regexp` (RE2 syntax and semantics) on top of the `regex` crate.
//!
//! The Go plugin compiled user patterns with `regexp.Compile`. The `regex` crate reads a similar
//! but different language, so this module does it in two steps:
//!
//! 1. A port of the checks in Go's `regexp/syntax` parser (`parse.go`) reads the pattern the way
//!    Go does. It rejects what Go rejects, with Go's error code and text, and it writes the
//!    pattern again in a form the `regex` crate reads with the same meaning: Go-only syntax
//!    (`\Q…\E`, octal escapes, a `{` that is not a repeat, `[` `&&` `--` `~~` as class literals,
//!    `(?)`, a repeat after a flag group, capture names Rust refuses) becomes plain syntax, each
//!    atom carries the Go flags in force where it was read, and `\p{Name}` becomes the explicit
//!    category or script Go resolves the name to (Go never uses script extensions).
//! 2. A rewrite of the `regex_syntax` AST of that text gives Go's ASCII semantics:
//!    `\d` is `[0-9]`, `\s` is `[\t\n\f\r ]`, `\w` is `[0-9A-Za-z_]`, and `\b` `\B` are ASCII word
//!    boundaries. The AST printer gives the final pattern.
//!
//! Known differences from Go, left as they are:
//!
//! - Go limits the size of the parsed tree (`expression too large`). This port follows Go's
//!   checks without the alternation factoring and without counting the runes of character
//!   classes, so that limit can trigger at a slightly different size. Patterns that reach it are
//!   thousands of characters long.
//! - Under `(?i)`, a negated bracket class that mixes a `\p` name Go does not case-fold (any name
//!   except `L Ll Lt Lu M Mn Common Greek Inherited Any Assigned ASCII`) with other items
//!   case-folds that name too.
//! - Go's Unicode tables are version 17. A name or character the `regex` crate does not know yet
//!   (for example `\p{Sidetic}`) gives a compile error from the `regex` crate.
//! - Capture names: a name Rust refuses (one that starts with a digit, or a repeated name) is
//!   kept as an unnamed group. Only the match result is used here, so this changes nothing.

use regex_syntax::ast::{
    self, Ast, ClassBracketed, ClassPerl, ClassPerlKind, ClassSet, ClassSetItem, ClassSetRange,
    ClassSetUnion, Flag, Flags, FlagsItem, FlagsItemKind, Group, GroupKind, HexLiteralKind, LiteralKind,
};
use std::collections::HashSet;

/// Go's `regexp/syntax.ErrorCode`: why Go refuses a pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoRegexErrorCode {
    ErrInternalError,
    ErrInvalidCharClass,
    ErrInvalidCharRange,
    ErrInvalidEscape,
    ErrInvalidNamedCapture,
    ErrInvalidPerlOp,
    ErrInvalidRepeatOp,
    ErrInvalidRepeatSize,
    ErrInvalidUtf8,
    ErrMissingBracket,
    ErrMissingParen,
    ErrMissingRepeatArgument,
    ErrTrailingBackslash,
    ErrUnexpectedParen,
    ErrNestingDepth,
    ErrLarge,
}

impl GoRegexErrorCode {
    /// The text of the Go error code, as `ErrorCode.String()` gives it.
    pub fn text(&self) -> &'static str {
        match self {
            GoRegexErrorCode::ErrInternalError => "regexp/syntax: internal error",
            GoRegexErrorCode::ErrInvalidCharClass => "invalid character class",
            GoRegexErrorCode::ErrInvalidCharRange => "invalid character class range",
            GoRegexErrorCode::ErrInvalidEscape => "invalid escape sequence",
            GoRegexErrorCode::ErrInvalidNamedCapture => "invalid named capture",
            GoRegexErrorCode::ErrInvalidPerlOp => "invalid or unsupported Perl syntax",
            GoRegexErrorCode::ErrInvalidRepeatOp => "invalid nested repetition operator",
            GoRegexErrorCode::ErrInvalidRepeatSize => "invalid repeat count",
            GoRegexErrorCode::ErrInvalidUtf8 => "invalid UTF-8",
            GoRegexErrorCode::ErrMissingBracket => "missing closing ]",
            GoRegexErrorCode::ErrMissingParen => "missing closing )",
            GoRegexErrorCode::ErrMissingRepeatArgument => "missing argument to repetition operator",
            GoRegexErrorCode::ErrTrailingBackslash => "trailing backslash at end of expression",
            GoRegexErrorCode::ErrUnexpectedParen => "unexpected )",
            GoRegexErrorCode::ErrNestingDepth => "expression nests too deeply",
            GoRegexErrorCode::ErrLarge => "expression too large",
        }
    }
}

/// The error code Go's `regexp.Compile` gives for the pattern, `None` when Go compiles it.
pub fn error_code(pattern: &str) -> Option<GoRegexErrorCode> {
    go_parse(pattern).err().map(|e| e.code)
}

/// Go's `err.Error()` for the pattern ("error parsing regexp: invalid escape sequence: `\q`"),
/// `None` when Go compiles it.
pub fn go_error_text(pattern: &str) -> Option<String> {
    go_parse(pattern).err().map(|e| e.text())
}

/// Compiles the pattern with Go's `regexp` syntax and semantics. A pattern Go refuses gives
/// `regex::Error::Syntax` with Go's error text.
pub fn compile(pattern: &str) -> Result<regex::Regex, regex::Error> {
    let tree = match go_parse(pattern) {
        Ok(tree) => tree,
        Err(e) => return Err(regex::Error::Syntax(e.text())),
    };
    if tree.height <= SHALLOW_HEIGHT {
        return compile_tree(&tree);
    }
    // The regex crate compiles recursively: a thread with a small stack overflows on the deep
    // nesting Go allows (about 700 groups in 2 MB). Compile deep trees on a thread of their own.
    let worker = std::thread::Builder::new().stack_size(DEEP_STACK).spawn(move || compile_tree(&tree));
    match worker.map(|w| w.join()) {
        Ok(Ok(result)) => result,
        _ => Err(regex::Error::CompiledTooBig(PROGRAM_LIMIT)),
    }
}

/// Go's tree as a `regex` crate pattern: rendered, then rewritten on the `regex_syntax` AST.
fn compile_tree(tree: &Node) -> Result<regex::Regex, regex::Error> {
    let mut rendered = String::new();
    render(tree, &mut rendered, &mut HashSet::new());
    let parsed = ast::parse::ParserBuilder::new().nest_limit(NEST_LIMIT).build().parse(&rendered);
    let Ok(mut ast) = parsed else {
        return build_regex(&rendered);
    };
    rewrite_ast(&mut ast);
    let mut out = String::new();
    if ast::print::Printer::new().print(&ast, &mut out).is_err() {
        return build_regex(&rendered);
    }
    build_regex(&out)
}

/// The tree height up to which `compile` runs on the caller's thread, and the stack of the
/// thread that compiles a deeper tree.
const SHALLOW_HEIGHT: i64 = 100;
const DEEP_STACK: usize = 64 << 20;

/// The `regex` crate's parser and compiler limits. Go allows a nesting depth of 1000 and a
/// program of 128 MB; the rendered pattern adds a group around some atoms.
const NEST_LIMIT: u32 = 10_000;
const PROGRAM_LIMIT: usize = 128 << 20;

fn build_regex(pattern: &str) -> Result<regex::Regex, regex::Error> {
    regex::RegexBuilder::new(pattern).nest_limit(NEST_LIMIT).size_limit(PROGRAM_LIMIT).build()
}

// ---- Go's parser ----------------------------------------------------------------------------

struct GoSyntaxError {
    code: GoRegexErrorCode,
    expr: String,
}

impl GoSyntaxError {
    fn new(code: GoRegexErrorCode, expr: &str) -> GoSyntaxError {
        GoSyntaxError { code, expr: expr.to_string() }
    }

    fn text(&self) -> String {
        format!("error parsing regexp: {}: `{}`", self.code.text(), self.expr)
    }
}

type Parsed<T> = Result<T, GoSyntaxError>;

// Go's syntax.Flags, as regexp.Compile sets them (syntax.Perl).
const FOLD_CASE: u32 = 1;
const CLASS_NL: u32 = 4;
const DOT_NL: u32 = 8;
const ONE_LINE: u32 = 16;
const NON_GREEDY: u32 = 32;
const PERL_X: u32 = 64;
const UNICODE_GROUPS: u32 = 128;
const PERL: u32 = CLASS_NL | ONE_LINE | PERL_X | UNICODE_GROUPS;

const MAX_HEIGHT: i64 = 1000;
const MAX_SIZE: i64 = (128 << 20) / 40;
const MAX_RUNE: u32 = 0x10FFFF;

/// Go's syntax.Op, in Go's order (merging char classes compares them).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Op {
    NoMatch,
    EmptyMatch,
    Literal,
    CharClass,
    AnyCharNotNl,
    AnyChar,
    BeginLine,
    EndLine,
    BeginText,
    EndText,
    WordBoundary,
    NoWordBoundary,
    Capture,
    Star,
    Plus,
    Quest,
    Repeat,
    Concat,
    Alternate,
    LeftParen,
    VerticalBar,
}

/// A node of Go's parse tree. A char class keeps its rendering in `text` instead of its runes.
struct Node {
    op: Op,
    flags: u32,
    subs: Vec<Node>,
    min: i64,
    max: i64,
    runes: Vec<u32>,
    text: String,
    single: Option<u32>,
    cap: bool,
    name: String,
    height: i64,
    size: i64,
}

impl Node {
    fn new(op: Op) -> Node {
        Node {
            op,
            flags: 0,
            subs: Vec::new(),
            min: 0,
            max: 0,
            runes: Vec::new(),
            text: String::new(),
            single: None,
            cap: false,
            name: String::new(),
            height: 1,
            size: 1,
        }
    }

    /// Sets height and size (Go's calcHeight and calcSize) from the subtrees' values.
    fn measure(&mut self) {
        self.height = 1 + self.subs.iter().map(|s| s.height).max().unwrap_or(0);
        let sub = self.subs.first().map(|s| s.size).unwrap_or(0);
        let size = match self.op {
            Op::Literal => self.runes.len() as i64,
            Op::Capture | Op::Star => 2 + sub,
            Op::Plus | Op::Quest => 1 + sub,
            Op::Concat => self.subs.iter().map(|s| s.size).sum(),
            Op::Alternate => {
                let n = self.subs.len() as i64;
                self.subs.iter().map(|s| s.size).sum::<i64>() + if n > 1 { n - 1 } else { 0 }
            }
            Op::Repeat => {
                if self.max == -1 {
                    if self.min == 0 { 2 + sub } else { 1 + self.min.saturating_mul(sub) }
                } else {
                    self.max.saturating_mul(sub).saturating_add(self.max - self.min)
                }
            }
            _ => 0,
        };
        self.size = size.max(1);
    }
}

struct Parser<'a> {
    flags: u32,
    stack: Vec<Node>,
    whole: &'a str,
    num_regexp: i64,
    free: i64,
    repeats: i64,
    sizing: bool,
}

fn go_parse(s: &str) -> Parsed<Node> {
    let mut p = Parser {
        flags: PERL,
        stack: Vec::new(),
        whole: s,
        num_regexp: 0,
        free: 0,
        repeats: 0,
        sizing: false,
    };
    let mut t = s;
    let mut last_repeat = "";
    while !t.is_empty() {
        let (rest, repeat) = p.step(t, last_repeat)?;
        t = rest;
        last_repeat = repeat;
    }
    p.concat()?;
    if p.swap_vertical_bar() {
        p.stack.pop();
    }
    p.alternate()?;
    if p.stack.len() != 1 {
        return Err(GoSyntaxError::new(GoRegexErrorCode::ErrMissingParen, s));
    }
    p.stack.pop().ok_or_else(|| GoSyntaxError::new(GoRegexErrorCode::ErrMissingParen, s))
}

/// `t` without its first `n` bytes ("" when shorter). Callers skip ASCII bytes only.
fn skip(t: &str, n: usize) -> &str {
    t.get(n..).unwrap_or("")
}

/// The part of `s` before its suffix `t`: Go's `s[:len(s)-len(t)]`.
fn prefix<'a>(s: &'a str, t: &str) -> &'a str {
    s.get(..s.len().saturating_sub(t.len())).unwrap_or(s)
}

/// Go's nextRune: an empty string gives U+FFFD and consumes nothing.
fn next_rune(s: &str) -> (char, &str) {
    match s.chars().next() {
        Some(c) => (c, skip(s, c.len_utf8())),
        None => (char::REPLACEMENT_CHARACTER, s),
    }
}

fn byte_at(t: &str, i: usize) -> u8 {
    t.as_bytes().get(i).copied().unwrap_or(0)
}

fn is_alnum(c: u32) -> bool {
    char::from_u32(c).is_some_and(|c| c.is_ascii_alphanumeric())
}

fn unhex(c: char) -> i64 {
    c.to_digit(16).map(i64::from).unwrap_or(-1)
}

impl<'a> Parser<'a> {
    /// One turn of Go's parse loop: the rest of the pattern and the repeat operator it read.
    fn step(&mut self, t: &'a str, last_repeat: &'a str) -> Parsed<(&'a str, &'a str)> {
        match byte_at(t, 0) {
            b'(' => {
                if self.flags & PERL_X != 0 && byte_at(t, 1) == b'?' {
                    return Ok((self.parse_perl_flags(t)?, ""));
                }
                let mut re = self.new_regexp(Op::LeftParen);
                re.cap = true;
                self.push_op(re)?;
                Ok((skip(t, 1), ""))
            }
            b'|' => {
                self.parse_vertical_bar()?;
                Ok((skip(t, 1), ""))
            }
            b')' => {
                self.parse_right_paren()?;
                Ok((skip(t, 1), ""))
            }
            b'^' => {
                let op = if self.flags & ONE_LINE != 0 { Op::BeginText } else { Op::BeginLine };
                self.op(op)?;
                Ok((skip(t, 1), ""))
            }
            b'$' => {
                let op = if self.flags & ONE_LINE != 0 { Op::EndText } else { Op::EndLine };
                self.op(op)?;
                Ok((skip(t, 1), ""))
            }
            b'.' => {
                let op = if self.flags & DOT_NL != 0 { Op::AnyChar } else { Op::AnyCharNotNl };
                self.op(op)?;
                Ok((skip(t, 1), ""))
            }
            b'[' => Ok((self.parse_class(t)?, "")),
            b'*' | b'+' | b'?' => {
                let op = match byte_at(t, 0) {
                    b'*' => Op::Star,
                    b'+' => Op::Plus,
                    _ => Op::Quest,
                };
                let after = self.repeat(op, 0, 0, t, skip(t, 1), last_repeat)?;
                Ok((after, t))
            }
            b'{' => {
                let Some((min, max, after)) = parse_repeat(t) else {
                    // If the repeat cannot be parsed, { is a literal.
                    self.literal('{' as u32)?;
                    return Ok((skip(t, 1), ""));
                };
                if !(0..=1000).contains(&min) || max > 1000 || max >= 0 && min > max {
                    // Numbers were too big, or max is present and min > max.
                    return Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidRepeatSize, prefix(t, after)));
                }
                let after = self.repeat(Op::Repeat, min, max, t, after, last_repeat)?;
                Ok((after, t))
            }
            b'\\' => Ok((self.parse_backslash(t)?, "")),
            _ => {
                let (c, rest) = next_rune(t);
                self.literal(c as u32)?;
                Ok((rest, ""))
            }
        }
    }

    fn parse_backslash(&mut self, t: &'a str) -> Parsed<&'a str> {
        if self.flags & PERL_X != 0 && t.len() >= 2 {
            let simple = match byte_at(t, 1) {
                b'A' => Some(Op::BeginText),
                b'b' => Some(Op::WordBoundary),
                b'B' => Some(Op::NoWordBoundary),
                b'z' => Some(Op::EndText),
                _ => None,
            };
            if let Some(op) = simple {
                self.op(op)?;
                return Ok(skip(t, 2));
            }
            match byte_at(t, 1) {
                // any byte; not supported
                b'C' => {
                    return Err(GoSyntaxError::new(
                        GoRegexErrorCode::ErrInvalidEscape,
                        prefix(t, skip(t, 2)),
                    ));
                }
                b'Q' => {
                    // \Q ... \E: the ... is always literals
                    let body = skip(t, 2);
                    let (lit, rest) = match body.find("\\E") {
                        Some(i) => (body.get(..i).unwrap_or(""), skip(body, i + 2)),
                        None => (body, ""),
                    };
                    for c in lit.chars() {
                        self.literal(c as u32)?;
                    }
                    return Ok(rest);
                }
                _ => {}
            }
        }

        let mut re = self.new_regexp(Op::CharClass);
        re.flags = self.flags;
        let fold = self.flags & FOLD_CASE != 0;

        // Look for Unicode character group like \p{Han}
        if t.len() >= 2
            && matches!(byte_at(t, 1), b'p' | b'P')
            && let Some((text, foldable, rest)) = self.parse_unicode_class(t)?
        {
            re.text = with_fold(&text, fold && foldable);
            self.push(re)?;
            return Ok(rest);
        }

        // Perl character class escape.
        if let Some((text, rest)) = self.parse_perl_class_escape(t) {
            re.text = with_fold(text, fold);
            self.push(re)?;
            return Ok(rest);
        }
        self.reuse();

        // Ordinary single-character escape.
        let (c, rest) = parse_escape(t)?;
        self.literal(c)?;
        Ok(rest)
    }

    fn new_regexp(&mut self, op: Op) -> Node {
        if self.free > 0 {
            self.free -= 1;
        } else {
            self.num_regexp += 1;
        }
        Node::new(op)
    }

    fn reuse(&mut self) {
        self.free += 1;
    }

    /// Go's checkLimits on the top of the stack (checkSize, then checkHeight).
    fn check_limits(&mut self) -> Parsed<()> {
        let Some(top) = self.stack.last() else {
            return Ok(());
        };
        let (op, min, max, size, height) = (top.op, top.min, top.max, top.size, top.height);
        let large = || GoSyntaxError::new(GoRegexErrorCode::ErrLarge, self.whole);
        if !self.sizing {
            if self.repeats == 0 {
                self.repeats = 1;
            }
            if op == Op::Repeat {
                let mut n = if max == -1 { min } else { max };
                if n <= 0 {
                    n = 1;
                }
                if n > MAX_SIZE / self.repeats {
                    self.repeats = MAX_SIZE;
                } else {
                    self.repeats *= n;
                }
            }
            if self.num_regexp >= MAX_SIZE / self.repeats {
                self.sizing = true;
                if self.stack.iter().any(|re| re.size > MAX_SIZE) {
                    return Err(large());
                }
            }
        }
        if self.sizing && size > MAX_SIZE {
            return Err(large());
        }
        if height > MAX_HEIGHT {
            return Err(GoSyntaxError::new(GoRegexErrorCode::ErrNestingDepth, self.whole));
        }
        Ok(())
    }

    /// Go's push: pushes re, merging a single-rune class into the literal below it.
    fn push(&mut self, mut re: Node) -> Parsed<()> {
        if let (Op::CharClass, Some(c)) = (re.op, re.single) {
            let flags = (self.flags & !FOLD_CASE) | (re.flags & FOLD_CASE);
            if self.maybe_concat(Some(c), flags) {
                return Ok(());
            }
            re.op = Op::Literal;
            re.runes = vec![c];
            re.flags = flags;
            re.text.clear();
        } else {
            // Incremental concatenation.
            self.maybe_concat(None, 0);
        }
        re.measure();
        self.stack.push(re);
        self.check_limits()
    }

    /// Pushes an operator node with the current flags.
    fn push_op(&mut self, mut re: Node) -> Parsed<()> {
        re.flags = self.flags;
        self.push(re)
    }

    fn op(&mut self, op: Op) -> Parsed<()> {
        let re = self.new_regexp(op);
        self.push_op(re)
    }

    /// Go's maybeConcat: joins the two literals on top of the stack. With `r`, the freed top
    /// node takes `r` and the call reports that `r` was pushed.
    fn maybe_concat(&mut self, r: Option<u32>, flags: u32) -> bool {
        let [.., re2, re1] = self.stack.as_mut_slice() else {
            return false;
        };
        if re1.op != Op::Literal || re2.op != Op::Literal || re1.flags & FOLD_CASE != re2.flags & FOLD_CASE {
            return false;
        }
        re2.runes.append(&mut re1.runes);
        re2.measure();
        if let Some(r) = r {
            re1.runes = vec![r];
            re1.flags = flags;
            re1.measure();
            return true;
        }
        self.stack.pop();
        self.reuse();
        false
    }

    fn literal(&mut self, r: u32) -> Parsed<()> {
        let mut re = self.new_regexp(Op::Literal);
        re.flags = self.flags;
        re.runes = vec![r];
        self.push(re)
    }

    /// Go's repeat: replaces the top of the stack with itself repeated. Returns the rest of the
    /// pattern after the operator.
    fn repeat(
        &mut self,
        op: Op,
        min: i64,
        max: i64,
        before: &'a str,
        after: &'a str,
        last_repeat: &'a str,
    ) -> Parsed<&'a str> {
        let mut flags = self.flags;
        let mut after = after;
        if self.flags & PERL_X != 0 {
            if after.starts_with('?') {
                after = skip(after, 1);
                flags ^= NON_GREEDY;
            }
            if !last_repeat.is_empty() {
                // In Perl it is not allowed to stack repetition operators:
                // a** is a syntax error, not a doubled star, and a++ means
                // something else entirely, which we don't support!
                return Err(GoSyntaxError::new(
                    GoRegexErrorCode::ErrInvalidRepeatOp,
                    prefix(last_repeat, after),
                ));
            }
        }
        let missing =
            || GoSyntaxError::new(GoRegexErrorCode::ErrMissingRepeatArgument, prefix(before, after));
        let Some(sub) = self.stack.pop() else {
            return Err(missing());
        };
        if sub.op >= Op::LeftParen {
            return Err(missing());
        }
        let mut re = self.new_regexp(op);
        re.min = min;
        re.max = max;
        re.flags = flags;
        re.subs = vec![sub];
        re.measure();
        let valid = !(op == Op::Repeat && (min >= 2 || max >= 2)) || repeat_is_valid(&re, 1000);
        self.stack.push(re);
        self.check_limits()?;
        if !valid {
            return Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidRepeatSize, prefix(before, after)));
        }
        Ok(after)
    }

    /// The index above the topmost `|` or `(` on the stack.
    fn pseudo_top(&self) -> usize {
        self.stack.iter().rposition(|re| re.op >= Op::LeftParen).map_or(0, |i| i + 1)
    }

    /// Go's concat: replaces the top of the stack (above the topmost '|' or '(') with its
    /// concatenation.
    fn concat(&mut self) -> Parsed<()> {
        self.maybe_concat(None, 0);
        let subs = self.stack.split_off(self.pseudo_top());
        if subs.is_empty() {
            let re = self.new_regexp(Op::EmptyMatch);
            return self.push(re);
        }
        let re = self.collapse(subs, Op::Concat);
        self.push(re)
    }

    /// Go's alternate: replaces the top of the stack (above the topmost '(') with its
    /// alternation.
    fn alternate(&mut self) -> Parsed<()> {
        let subs = self.stack.split_off(self.pseudo_top());
        if subs.is_empty() {
            let re = self.new_regexp(Op::NoMatch);
            return self.push(re);
        }
        let re = self.collapse(subs, Op::Alternate);
        self.push(re)
    }

    /// Go's collapse, without the factoring of common prefixes in an alternation.
    fn collapse(&mut self, mut subs: Vec<Node>, op: Op) -> Node {
        if subs.len() == 1
            && let Some(only) = subs.pop()
        {
            return only;
        }
        let mut re = self.new_regexp(op);
        for sub in subs {
            if sub.op == op {
                re.subs.extend(sub.subs);
                self.reuse();
            } else {
                re.subs.push(sub);
            }
        }
        re.measure();
        re
    }

    /// Go's parseVerticalBar.
    fn parse_vertical_bar(&mut self) -> Parsed<()> {
        self.concat()?;
        if !self.swap_vertical_bar() {
            self.op(Op::VerticalBar)?;
        }
        Ok(())
    }

    /// Go's swapVerticalBar: if the top of the stack is an element followed by a '|', swaps
    /// the two (merging two char classes around the bar into one).
    fn swap_vertical_bar(&mut self) -> bool {
        let n = self.stack.len();
        if n >= 3
            && self.stack[n - 2].op == Op::VerticalBar
            && is_char_class(&self.stack[n - 1])
            && is_char_class(&self.stack[n - 3])
            && let Some(mut re1) = self.stack.pop()
        {
            let re3 = &mut self.stack[n - 3];
            // Make re3 the more complex of the two.
            if re1.op > re3.op {
                std::mem::swap(&mut re1, re3);
            }
            merge_char_class(re3, &re1);
            self.reuse();
            return true;
        }
        if n >= 2 && self.stack[n - 2].op == Op::VerticalBar {
            self.stack.swap(n - 2, n - 1);
            return true;
        }
        false
    }

    /// Go's parseRightParen.
    fn parse_right_paren(&mut self) -> Parsed<()> {
        self.concat()?;
        if self.swap_vertical_bar() {
            self.stack.pop();
        }
        self.alternate()?;
        let unexpected = || GoSyntaxError::new(GoRegexErrorCode::ErrUnexpectedParen, self.whole);
        if self.stack.len() < 2 {
            return Err(unexpected());
        }
        let (Some(re1), Some(mut re2)) = (self.stack.pop(), self.stack.pop()) else {
            return Err(unexpected());
        };
        if re2.op != Op::LeftParen {
            return Err(unexpected());
        }
        // Restore flags at time of paren.
        self.flags = re2.flags;
        if !re2.cap {
            // Just for grouping.
            return self.push(re1);
        }
        re2.op = Op::Capture;
        re2.subs = vec![re1];
        self.push(re2)
    }

    /// Go's parsePerlFlags: a flag setting, a non-capturing group or a named capture.
    fn parse_perl_flags(&mut self, s: &'a str) -> Parsed<&'a str> {
        let t = s;
        let starts_with_p = t.len() > 4 && byte_at(t, 2) == b'P' && byte_at(t, 3) == b'<';
        let starts_with_name = t.len() > 3 && byte_at(t, 2) == b'<';
        if starts_with_p || starts_with_name {
            // position of expr start
            let expr_start = if starts_with_name { 3 } else { 4 };
            let Some(end) = t.find('>') else {
                return Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidNamedCapture, s));
            };
            let capture = t.get(..end + 1).unwrap_or(t);
            let name = t.get(expr_start..end).unwrap_or("");
            if !is_valid_capture_name(name) {
                return Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidNamedCapture, capture));
            }
            // Like ordinary capture, but named.
            let mut re = self.new_regexp(Op::LeftParen);
            re.cap = true;
            re.name = name.to_string();
            self.push_op(re)?;
            return Ok(skip(t, end + 1));
        }

        // Non-capturing group. Might also twiddle Perl flags.
        let mut t = skip(t, 2);
        let mut flags = self.flags;
        let mut sign = 1;
        let mut saw_flag = false;
        while !t.is_empty() {
            let (c, rest) = next_rune(t);
            t = rest;
            match c {
                'i' => {
                    flags |= FOLD_CASE;
                    saw_flag = true;
                }
                'm' => {
                    flags &= !ONE_LINE;
                    saw_flag = true;
                }
                's' => {
                    flags |= DOT_NL;
                    saw_flag = true;
                }
                'U' => {
                    flags |= NON_GREEDY;
                    saw_flag = true;
                }
                // Switch to negation.
                '-' => {
                    if sign < 0 {
                        break;
                    }
                    sign = -1;
                    // Invert flags so that | above turn into &^ and vice versa.
                    // We'll invert flags again before using it below.
                    flags = !flags;
                    saw_flag = false;
                }
                // End of flags, starting group or not.
                ':' | ')' => {
                    if sign < 0 {
                        if !saw_flag {
                            break;
                        }
                        flags = !flags;
                    }
                    if c == ':' {
                        // Open new group
                        self.op(Op::LeftParen)?;
                    }
                    self.flags = flags;
                    return Ok(t);
                }
                _ => break,
            }
        }
        Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidPerlOp, prefix(s, t)))
    }

    /// Go's parseClass: a bracket class at the start of `s`, pushed on the stack.
    fn parse_class(&mut self, s: &'a str) -> Parsed<&'a str> {
        let mut t = skip(s, 1); // chop [
        let mut re = self.new_regexp(Op::CharClass);
        re.flags = self.flags;
        let fold = self.flags & FOLD_CASE != 0;

        let mut negated = false;
        if t.starts_with('^') {
            negated = true;
            t = skip(t, 1);
        }

        // Each item's text, and whether Go case-folds it under (?i).
        let mut items: Vec<(String, bool)> = Vec::new();
        let mut single = None;
        let mut first = true; // ] and - are okay as first char in class
        while t.is_empty() || !t.starts_with(']') || first {
            first = false;

            // Look for POSIX [:alnum:] etc.
            if t.len() > 2
                && t.starts_with("[:")
                && let Some((name, rest)) = parse_named_class(t)?
            {
                items.push((name.to_string(), true));
                t = rest;
                continue;
            }

            // Look for Unicode character group like \p{Han}.
            if let Some((text, foldable, rest)) = self.parse_unicode_class(t)? {
                items.push((text, foldable));
                t = rest;
                continue;
            }

            // Look for Perl character class symbols (extension).
            if let Some((text, rest)) = self.parse_perl_class_escape(t) {
                items.push((text.to_string(), true));
                t = rest;
                continue;
            }

            // Single character or simple range.
            let rng = t;
            let (lo, rest) = parse_class_char(t, s)?;
            t = rest;
            let mut hi = lo;
            // [a-] means (a|-) so check for final ].
            if t.len() >= 2 && byte_at(t, 0) == b'-' && byte_at(t, 1) != b']' {
                let (h, rest) = parse_class_char(skip(t, 1), s)?;
                t = rest;
                hi = h;
                if hi < lo {
                    return Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidCharRange, prefix(rng, t)));
                }
            }
            single = if items.is_empty() && lo == hi { Some(lo) } else { None };
            items.push((class_range(lo, hi), true));
        }
        t = skip(t, 1); // chop ]

        if items.len() != 1 || negated {
            single = None;
        }
        re.single = single;
        re.text = class_text(&items, negated, fold);
        self.push(re)?;
        Ok(t)
    }

    /// Go's parsePerlClassEscape: `\d \D \s \S \w \W` at the start of `s`.
    fn parse_perl_class_escape(&self, s: &'a str) -> Option<(&'a str, &'a str)> {
        if self.flags & PERL_X == 0 || s.len() < 2 || !s.starts_with('\\') {
            return None;
        }
        if !matches!(byte_at(s, 1), b'd' | b'D' | b's' | b'S' | b'w' | b'W') {
            return None;
        }
        Some((s.get(..2)?, skip(s, 2)))
    }

    /// Go's parseUnicodeClass: `\pN`, `\p{Name}`, `\PN`, `\P{^Name}` at the start of `s`.
    /// Returns the class in the `regex` crate's syntax, whether Go case-folds it, and the rest.
    fn parse_unicode_class(&self, s: &'a str) -> Parsed<Option<(String, bool, &'a str)>> {
        if self.flags & UNICODE_GROUPS == 0 || s.len() < 2 || !s.starts_with('\\') {
            return Ok(None);
        }
        let mut sign = match byte_at(s, 1) {
            b'p' => 1,
            b'P' => -1,
            _ => return Ok(None),
        };
        let (c, t) = next_rune(skip(s, 2));
        let (seq, mut name, rest) = if c != '{' {
            // Single-letter name.
            let seq = prefix(s, t);
            (seq, skip(seq, 2), t)
        } else {
            // Name is in braces.
            let Some(end) = s.find('}') else {
                return Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidCharRange, s));
            };
            (s.get(..end + 1).unwrap_or(s), s.get(3..end).unwrap_or(""), skip(s, end + 1))
        };

        // Group can have leading negation too.  \p{^Han} == \P{Han}, \P{^Han} == \p{Han}.
        if let Some(stripped) = name.strip_prefix('^') {
            sign = -sign;
            name = stripped;
        }

        let Some((property, table_sign, foldable)) = unicode_table(name) else {
            return Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidCharRange, seq));
        };
        if table_sign < 0 {
            sign = -sign;
        }
        if property == "gc=Cs" {
            // Surrogates: Rust has none, and Go never matches one in UTF-8 text.
            let text = if sign < 0 { "\\p{Any}" } else { NOTHING };
            return Ok(Some((text.to_string(), foldable, rest)));
        }
        let letter = if sign < 0 { 'P' } else { 'p' };
        Ok(Some((format!("\\{letter}{{{property}}}"), foldable, rest)))
    }
}

fn is_char_class(re: &Node) -> bool {
    re.op == Op::Literal && re.runes.len() == 1
        || matches!(re.op, Op::CharClass | Op::AnyCharNotNl | Op::AnyChar)
}

/// Go's mergeCharClass: dst = dst|src. The union is kept as an alternation of the two.
fn merge_char_class(dst: &mut Node, src: &Node) {
    let union = |dst: &Node| {
        let (mut a, mut b) = (String::new(), String::new());
        render_atom(dst, &mut a);
        render_atom(src, &mut b);
        format!("(?:{a}|{b})")
    };
    match dst.op {
        // src doesn't add anything.
        Op::AnyChar => {}
        Op::AnyCharNotNl => {
            // src might add \n
            if src.op == Op::Literal && src.runes == [u32::from('\n')] {
                dst.op = Op::AnyChar;
                dst.text.clear();
            } else {
                dst.text = union(dst);
            }
        }
        Op::CharClass => {
            dst.text = union(dst);
            dst.single = None;
        }
        Op::Literal => {
            // both literal
            if src.runes == dst.runes && src.flags == dst.flags {
                return;
            }
            dst.text = union(dst);
            dst.op = Op::CharClass;
            dst.runes.clear();
            dst.single = None;
        }
        _ => {}
    }
}

/// Go's repeatIsValid: the repeat and the repeats inside it make at most `n` copies of the
/// innermost thing.
fn repeat_is_valid(re: &Node, mut n: i64) -> bool {
    if re.op == Op::Repeat {
        let mut m = re.max;
        if m == 0 {
            return true;
        }
        if m < 0 {
            m = re.min;
        }
        if m > n {
            return false;
        }
        if m > 0 {
            n /= m;
        }
    }
    re.subs.iter().all(|sub| repeat_is_valid(sub, n))
}

/// Go's parseRepeat: `{min}` (max=min), `{min,}` (max=-1) or `{min,max}`. `None` when `s` is not
/// of that form; min -1 when a number is too big.
fn parse_repeat(s: &str) -> Option<(i64, i64, &str)> {
    let s = s.strip_prefix('{')?;
    let (mut min, s) = parse_int(s)?;
    if s.is_empty() {
        return None;
    }
    let (max, s) = if let Some(s) = s.strip_prefix(',') {
        if s.is_empty() {
            return None;
        }
        if s.starts_with('}') {
            (-1, s)
        } else {
            let (max, s) = parse_int(s)?;
            if max < 0 {
                // parseInt found too big a number
                min = -1;
            }
            (max, s)
        }
    } else {
        (min, s)
    };
    let rest = s.strip_prefix('}')?;
    Some((min, max, rest))
}

/// Go's parseInt: a decimal integer without leading zeros, -1 when too big.
fn parse_int(s: &str) -> Option<(i64, &str)> {
    if !s.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    // Disallow leading zeros.
    if s.len() >= 2 && s.starts_with('0') && byte_at(s, 1).is_ascii_digit() {
        return None;
    }
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    let mut n: i64 = 0;
    for d in s.bytes().take(digits) {
        // Avoid overflow.
        if n >= 100_000_000 {
            n = -1;
            break;
        }
        n = n * 10 + i64::from(d - b'0');
    }
    Some((n, skip(s, digits)))
}

/// Go's isValidCaptureName: [A-Za-z0-9_]+.
fn is_valid_capture_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// Go's parseEscape: the code point of the escape at the start of `s`, and the rest.
fn parse_escape(s: &str) -> Parsed<(u32, &str)> {
    let t = skip(s, 1);
    if t.is_empty() {
        return Err(GoSyntaxError::new(GoRegexErrorCode::ErrTrailingBackslash, ""));
    }
    let (c, mut t) = next_rune(t);
    let octal = |t: &str| byte_at(t, 0).is_ascii_digit() && byte_at(t, 0) <= b'7';
    match c {
        // Octal escapes. A single non-zero digit is a backreference; not supported.
        '0'..='7' if c == '0' || octal(t) => {
            // Consume up to three octal digits; already have one.
            let mut r = u32::from(c) - u32::from('0');
            for _ in 1..3 {
                if !octal(t) {
                    break;
                }
                r = r * 8 + u32::from(byte_at(t, 0) - b'0');
                t = skip(t, 1);
            }
            return Ok((r, t));
        }
        // Hexadecimal escapes.
        'x' if !t.is_empty() => {
            let (c, rest) = next_rune(t);
            t = rest;
            if c == '{' {
                // Any number of digits in braces.
                let mut nhex = 0;
                let mut r: i64 = 0;
                loop {
                    if t.is_empty() {
                        return Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidEscape, prefix(s, t)));
                    }
                    let (c, rest) = next_rune(t);
                    t = rest;
                    if c == '}' {
                        break;
                    }
                    let v = unhex(c);
                    if v < 0 {
                        return Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidEscape, prefix(s, t)));
                    }
                    r = r * 16 + v;
                    if r > i64::from(MAX_RUNE) {
                        return Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidEscape, prefix(s, t)));
                    }
                    nhex += 1;
                }
                if nhex > 0 {
                    return Ok((r as u32, t));
                }
            } else {
                // Easy case: two hex digits.
                let x = unhex(c);
                let (c, rest) = next_rune(t);
                t = rest;
                let y = unhex(c);
                if x >= 0 && y >= 0 {
                    return Ok(((x * 16 + y) as u32, t));
                }
            }
        }
        // C escapes. There is no case 'b', to avoid misparsing the Perl word-boundary \b.
        'a' => return Ok((0x07, t)),
        'f' => return Ok((0x0C, t)),
        'n' => return Ok((0x0A, t)),
        'r' => return Ok((0x0D, t)),
        't' => return Ok((0x09, t)),
        'v' => return Ok((0x0B, t)),
        // Escaped non-word characters are always themselves.
        _ if c.is_ascii() && !is_alnum(u32::from(c)) => return Ok((u32::from(c), t)),
        _ => {}
    }
    Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidEscape, prefix(s, t)))
}

/// Go's parseClassChar: one character of a bracket class.
fn parse_class_char<'a>(s: &'a str, whole_class: &str) -> Parsed<(u32, &'a str)> {
    if s.is_empty() {
        return Err(GoSyntaxError::new(GoRegexErrorCode::ErrMissingBracket, whole_class));
    }
    // Allow regular escape sequences even though many need not be escaped in this context.
    if s.starts_with('\\') {
        return parse_escape(s);
    }
    let (c, rest) = next_rune(s);
    Ok((u32::from(c), rest))
}

/// Go's parseNamedClass: a POSIX class like `[:alnum:]` at the start of `s`. The `regex` crate
/// spells these the same way.
fn parse_named_class(s: &str) -> Parsed<Option<(&str, &str)>> {
    if !s.starts_with("[:") {
        return Ok(None);
    }
    let Some(i) = skip(s, 2).find(":]") else {
        return Ok(None);
    };
    let i = i + 2;
    let name = s.get(..i + 2).unwrap_or(s);
    let rest = skip(s, i + 2);
    let inner = name.get(2..name.len().saturating_sub(2)).unwrap_or("");
    let base = inner.strip_prefix('^').unwrap_or(inner);
    const POSIX: [&str; 14] = [
        "alnum", "alpha", "ascii", "blank", "cntrl", "digit", "graph", "lower", "print", "punct", "space",
        "upper", "word", "xdigit",
    ];
    if !POSIX.contains(&base) {
        return Err(GoSyntaxError::new(GoRegexErrorCode::ErrInvalidCharRange, name));
    }
    Ok(Some((name, rest)))
}

// Go's unicode tables: category names, script names and category aliases (Go 1.27, Unicode 17).
const GO_CATEGORIES: &str = "C Cc Cf Cn Co Cs L LC Ll Lm Lo Lt Lu M Mc Me Mn N Nd Nl No P Pc Pd Pe Pf Pi Po \
    Ps S Sc Sk Sm So Z Zl Zp Zs";
const GO_SCRIPTS: &str = "Adlam Ahom Anatolian_Hieroglyphs Arabic Armenian Avestan Balinese Bamum \
    Bassa_Vah Batak Bengali Beria_Erfe Bhaiksuki Bopomofo Brahmi Braille Buginese Buhid \
    Canadian_Aboriginal Carian Caucasian_Albanian Chakma Cham Cherokee Chorasmian Common Coptic \
    Cuneiform Cypriot Cypro_Minoan Cyrillic Deseret Devanagari Dives_Akuru Dogra Duployan \
    Egyptian_Hieroglyphs Elbasan Elymaic Ethiopic Garay Georgian Glagolitic Gothic Grantha Greek \
    Gujarati Gunjala_Gondi Gurmukhi Gurung_Khema Han Hangul Hanifi_Rohingya Hanunoo Hatran Hebrew \
    Hiragana Imperial_Aramaic Inherited Inscriptional_Pahlavi Inscriptional_Parthian Javanese Kaithi \
    Kannada Katakana Kawi Kayah_Li Kharoshthi Khitan_Small_Script Khmer Khojki Khudawadi Kirat_Rai \
    Lao Latin Lepcha Limbu Linear_A Linear_B Lisu Lycian Lydian Mahajani Makasar Malayalam Mandaic \
    Manichaean Marchen Masaram_Gondi Medefaidrin Meetei_Mayek Mende_Kikakui Meroitic_Cursive \
    Meroitic_Hieroglyphs Miao Modi Mongolian Mro Multani Myanmar Nabataean Nag_Mundari Nandinagari \
    New_Tai_Lue Newa Nko Nushu Nyiakeng_Puachue_Hmong Ogham Ol_Chiki Ol_Onal Old_Hungarian \
    Old_Italic Old_North_Arabian Old_Permic Old_Persian Old_Sogdian Old_South_Arabian Old_Turkic \
    Old_Uyghur Oriya Osage Osmanya Pahawh_Hmong Palmyrene Pau_Cin_Hau Phags_Pa Phoenician \
    Psalter_Pahlavi Rejang Runic Samaritan Saurashtra Sharada Shavian Siddham Sidetic SignWriting \
    Sinhala Sogdian Sora_Sompeng Soyombo Sundanese Sunuwar Syloti_Nagri Syriac Tagalog Tagbanwa \
    Tai_Le Tai_Tham Tai_Viet Tai_Yo Takri Tamil Tangsa Tangut Telugu Thaana Thai Tibetan Tifinagh \
    Tirhuta Todhri Tolong_Siki Toto Tulu_Tigalari Ugaritic Vai Vithkuqi Wancho Warang_Citi Yezidi \
    Yi Zanabazar_Square";
const GO_CATEGORY_ALIASES: &str = "Cased_Letter=LC Close_Punctuation=Pe Combining_Mark=M \
    Connector_Punctuation=Pc Control=Cc Currency_Symbol=Sc Dash_Punctuation=Pd Decimal_Number=Nd \
    Enclosing_Mark=Me Final_Punctuation=Pf Format=Cf Initial_Punctuation=Pi Letter=L Letter_Number=Nl \
    Line_Separator=Zl Lowercase_Letter=Ll Mark=M Math_Symbol=Sm Modifier_Letter=Lm Modifier_Symbol=Sk \
    Nonspacing_Mark=Mn Number=N Open_Punctuation=Ps Other=C Other_Letter=Lo Other_Number=No \
    Other_Punctuation=Po Other_Symbol=So Paragraph_Separator=Zp Private_Use=Co Punctuation=P \
    Separator=Z Space_Separator=Zs Spacing_Mark=Mc Surrogate=Cs Symbol=S Titlecase_Letter=Lt \
    Unassigned=Cn Uppercase_Letter=Lu cntrl=Cc digit=Nd punct=P";
// The categories and scripts that have a Go fold table (unicode.FoldCategory, FoldScript).
const GO_FOLD_CATEGORIES: [&str; 6] = ["L", "Ll", "Lt", "Lu", "M", "Mn"];
const GO_FOLD_SCRIPTS: [&str; 3] = ["Common", "Greek", "Inherited"];

/// Go's canonicalName: a leading uppercase letter, then lowercase letters, without underscores,
/// spaces and hyphens.
fn canonical_name(name: &str) -> String {
    let mut out = Vec::with_capacity(name.len());
    let mut first = true;
    for &c in name.as_bytes() {
        if matches!(c, b'_' | b'-' | b' ') {
            continue;
        }
        if first {
            out.push(c.to_ascii_uppercase());
            first = false;
        } else {
            out.push(c.to_ascii_lowercase());
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Go's unicodeTable: the property a `\p` name stands for, in the `regex` crate's syntax, the
/// sign (-1 when the class is inverted) and whether Go has a fold table for it.
fn unicode_table(name: &str) -> Option<(String, i32, bool)> {
    let name = canonical_name(name);
    // Special cases: Any, Assigned, and ASCII. Also LC is the only non-canonical Categories key.
    match name.as_str() {
        "Any" => return Some(("Any".to_string(), 1, true)),
        "Assigned" => return Some(("gc=Cn".to_string(), -1, true)),
        "Ascii" => return Some(("ASCII".to_string(), 1, true)),
        "Lc" => return Some(("gc=LC".to_string(), 1, false)),
        _ => {}
    }
    let category = |actual: &str| Some((format!("gc={actual}"), 1, GO_FOLD_CATEGORIES.contains(&actual)));
    let script = |actual: &str| Some((format!("sc={actual}"), 1, GO_FOLD_SCRIPTS.contains(&actual)));
    if let Some(actual) = GO_CATEGORIES.split_whitespace().find(|k| *k == name) {
        return category(actual);
    }
    if let Some(actual) = GO_SCRIPTS.split_whitespace().find(|k| *k == name) {
        return script(actual);
    }
    let alias = GO_CATEGORY_ALIASES
        .split_whitespace()
        .filter_map(|pair| pair.split_once('='))
        .find(|(alias, _)| canonical_name(alias) == name);
    if let Some((_, actual)) = alias {
        return category(actual);
    }
    if let Some(actual) = GO_SCRIPTS.split_whitespace().find(|k| canonical_name(k) == name) {
        return script(actual);
    }
    None
}

// ---- Rendering for the regex crate ----------------------------------------------------------

/// A code point as a literal the `regex` crate reads the same way anywhere, inside or outside a
/// class.
fn char_text(c: u32) -> String {
    if is_alnum(c) {
        char::from_u32(c).map(String::from).unwrap_or_default()
    } else {
        format!("\\x{{{c:X}}}")
    }
}

/// A class range lo-hi. Rust has no surrogate code points: they are left out of the range.
fn class_range(lo: u32, hi: u32) -> String {
    const SURROGATES: std::ops::RangeInclusive<u32> = 0xD800..=0xDFFF;
    let lo = if SURROGATES.contains(&lo) { 0xE000 } else { lo };
    let hi = if SURROGATES.contains(&hi) { 0xD7FF } else { hi };
    if lo > hi {
        // Only surrogates: a class item that matches nothing.
        return NOTHING.to_string();
    }
    if lo == hi { char_text(lo) } else { format!("{}-{}", char_text(lo), char_text(hi)) }
}

/// A class that matches nothing.
const NOTHING: &str = "[^\\x{0}-\\x{10FFFF}]";

fn with_fold(text: &str, fold: bool) -> String {
    if fold { format!("(?i:{text})") } else { text.to_string() }
}

/// A bracket class from its items. Under (?i) Go folds each item with its own fold table, so an
/// item without one stays out of the case-insensitive part.
fn class_text(items: &[(String, bool)], negated: bool, fold: bool) -> String {
    let neg = if negated { "^" } else { "" };
    let join = |keep: bool| items.iter().filter(|i| i.1 == keep).map(|i| i.0.as_str()).collect::<String>();
    if !fold {
        return format!("[{neg}{}]", join(true) + &join(false));
    }
    let unfolded = join(false);
    if unfolded.is_empty() || negated && items.iter().any(|i| i.1) {
        return format!("(?i:[{neg}{}])", join(true) + &unfolded);
    }
    let folded = join(true);
    if folded.is_empty() {
        return format!("[{neg}{unfolded}]");
    }
    format!("(?:(?i:[{folded}])|[{unfolded}])")
}

/// A node that is a single atom (literal, class, dot) in the `regex` crate's syntax.
fn render_atom(re: &Node, out: &mut String) {
    match re.op {
        Op::Literal => {
            let text: String = re.runes.iter().map(|&c| literal_text(c)).collect();
            out.push_str(&with_fold(&text, re.flags & FOLD_CASE != 0));
        }
        _ if !re.text.is_empty() => out.push_str(&re.text),
        Op::AnyChar => out.push_str("(?s:.)"),
        Op::AnyCharNotNl => out.push_str("(?-s:.)"),
        _ => render(re, out, &mut HashSet::new()),
    }
}

fn literal_text(c: u32) -> String {
    if (0xD800..=0xDFFF).contains(&c) {
        // A surrogate never matches UTF-8 text.
        return NOTHING.to_string();
    }
    char_text(c)
}

/// The parse tree in the `regex` crate's syntax. Every atom carries its own flags, so the text
/// never sets a flag for what follows it.
fn render(re: &Node, out: &mut String, names: &mut HashSet<String>) {
    match re.op {
        Op::NoMatch => out.push_str(NOTHING),
        Op::EmptyMatch => out.push_str("(?:)"),
        Op::Literal | Op::CharClass | Op::AnyChar | Op::AnyCharNotNl => render_atom(re, out),
        Op::BeginLine => out.push_str("(?m:^)"),
        Op::EndLine => out.push_str("(?m:$)"),
        Op::BeginText => out.push_str("\\A"),
        Op::EndText => out.push_str("\\z"),
        Op::WordBoundary => out.push_str("\\b"),
        Op::NoWordBoundary => out.push_str("\\B"),
        Op::Capture => {
            let rust_name = re.name.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic());
            if rust_name && names.insert(re.name.clone()) {
                out.push_str(&format!("(?P<{}>", re.name));
            } else {
                out.push('(');
            }
            for sub in &re.subs {
                render(sub, out, names);
            }
            out.push(')');
        }
        Op::Star | Op::Plus | Op::Quest | Op::Repeat => {
            out.push_str("(?:");
            for sub in &re.subs {
                render(sub, out, names);
            }
            out.push(')');
            match re.op {
                Op::Star => out.push('*'),
                Op::Plus => out.push('+'),
                Op::Quest => out.push('?'),
                _ if re.max == -1 => out.push_str(&format!("{{{},}}", re.min)),
                _ if re.max == re.min => out.push_str(&format!("{{{}}}", re.min)),
                _ => out.push_str(&format!("{{{},{}}}", re.min, re.max)),
            }
            if re.flags & NON_GREEDY != 0 {
                out.push('?');
            }
        }
        Op::Concat => {
            for sub in &re.subs {
                render(sub, out, names);
            }
        }
        Op::Alternate => {
            out.push_str("(?:");
            for (i, sub) in re.subs.iter().enumerate() {
                if i > 0 {
                    out.push('|');
                }
                render(sub, out, names);
            }
            out.push(')');
        }
        Op::LeftParen | Op::VerticalBar => {}
    }
}

// ---- Go's ASCII classes on the regex_syntax AST ---------------------------------------------

/// Replaces the Perl classes with Go's ASCII sets and the word boundaries with ASCII ones.
fn rewrite_ast(node: &mut Ast) {
    match node {
        Ast::ClassPerl(class) => {
            let bracketed = perl_bracket(class);
            *node = Ast::ClassBracketed(Box::new(bracketed));
        }
        Ast::Assertion(assertion)
            if matches!(
                assertion.kind,
                ast::AssertionKind::WordBoundary | ast::AssertionKind::NotWordBoundary
            ) =>
        {
            let span = assertion.span;
            let inner = Ast::Assertion(assertion.clone());
            let flags = Flags {
                span,
                items: vec![
                    FlagsItem { span, kind: FlagsItemKind::Negation },
                    FlagsItem { span, kind: FlagsItemKind::Flag(Flag::Unicode) },
                ],
            };
            *node = Ast::Group(Box::new(Group {
                span,
                kind: GroupKind::NonCapturing(flags),
                ast: Box::new(inner),
            }));
        }
        Ast::ClassBracketed(class) => rewrite_set(&mut class.kind),
        Ast::Repetition(repetition) => rewrite_ast(&mut repetition.ast),
        Ast::Group(group) => rewrite_ast(&mut group.ast),
        Ast::Alternation(alternation) => alternation.asts.iter_mut().for_each(rewrite_ast),
        Ast::Concat(concat) => concat.asts.iter_mut().for_each(rewrite_ast),
        _ => {}
    }
}

fn rewrite_set(set: &mut ClassSet) {
    match set {
        ClassSet::Item(item) => rewrite_item(item),
        ClassSet::BinaryOp(op) => {
            rewrite_set(&mut op.lhs);
            rewrite_set(&mut op.rhs);
        }
    }
}

fn rewrite_item(item: &mut ClassSetItem) {
    match item {
        ClassSetItem::Perl(class) => {
            let bracketed = perl_bracket(class);
            *item = ClassSetItem::Bracketed(Box::new(bracketed));
        }
        ClassSetItem::Bracketed(class) => rewrite_set(&mut class.kind),
        ClassSetItem::Union(union) => union.items.iter_mut().for_each(rewrite_item),
        _ => {}
    }
}

/// Go's `\d` `[0-9]`, `\s` `[\t\n\f\r ]` and `\w` `[0-9A-Za-z_]` (negated for `\D` `\S` `\W`).
fn perl_bracket(class: &ClassPerl) -> ClassBracketed {
    let span = class.span;
    let literal = |c: char| ast::Literal { span, kind: LiteralKind::HexBrace(HexLiteralKind::X), c };
    let range =
        |a: char, b: char| ClassSetItem::Range(ClassSetRange { span, start: literal(a), end: literal(b) });
    let items = match class.kind {
        ClassPerlKind::Digit => vec![range('0', '9')],
        ClassPerlKind::Space => {
            ['\t', '\n', '\x0C', '\r', ' '].into_iter().map(|c| ClassSetItem::Literal(literal(c))).collect()
        }
        ClassPerlKind::Word => {
            vec![range('0', '9'), range('A', 'Z'), range('a', 'z'), ClassSetItem::Literal(literal('_'))]
        }
    };
    ClassBracketed { span, negated: class.negated, kind: ClassSet::union(ClassSetUnion { span, items }) }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Generated by regex-go/table (Go 1.27 regexp).
    const GO_INPUTS: &[&str] = &[
        "abc",
        "ABC",
        "a1",
        "\u{663}",
        "\u{e9}",
        "\u{a0}",
        "a b",
        "x\u{a}y",
        "\u{17f}",
        "\u{212a}",
        "foo_bar",
        "\u{fc}ber",
        "",
        "aaa",
        "\u{3b1}",
        "a.b",
        "x*+y",
        "\u{2028}",
        "\u{b}",
        "a{,5}",
        "ber",
        "b\u{a}b",
        "\u{c}\u{9}\u{d}",
        "AB\u{a}abc",
        "\u{3a9}",
        "x\u{a}12",
    ];
    const GO_CASES: &[(&str, &str, &str, &str)] = &[
        ("abc", "", "", "10000000000000000000000100"),
        ("a.c", "", "", "10000000000000000000000100"),
        ("\\d+", "", "", "00100000000000000001000001"),
        ("\\D", "", "", "11111111111101111111111111"),
        ("\\w+", "", "", "11100011001101011001110101"),
        ("\\W", "", "", "00011111110100111111011111"),
        ("\\s", "", "", "00000011000000000000011101"),
        ("\\S", "", "", "11111111111101111111110111"),
        ("\\bfoo\\b", "", "", "00000000000000000000000000"),
        ("\\Bo\\B", "", "", "00000000001000000000000000"),
        ("(?i)abc", "", "", "11000000000000000000000100"),
        ("(?i)k", "", "", "00000000010000000000000000"),
        ("(?i)\\w", "", "", "11100011111101011001110101"),
        ("(?i)[a-z]+", "", "", "11100011111101011001110101"),
        ("(?i)\u{17f}", "", "", "00000000100000000000000000"),
        ("\\pL", "", "", "11101011111101111001110111"),
        ("\\PL", "", "", "00110111001000011111011101"),
        ("\\p{L}", "", "", "11101011111101111001110111"),
        ("\\p{Greek}", "", "", "00000000000000100000000010"),
        ("\\p{greek}", "", "", "00000000000000100000000010"),
        ("\\p{Letter}", "", "", "11101011111101111001110111"),
        ("\\p{^L}", "", "", "00110111001000011111011101"),
        ("\\pN", "", "", "00110000000000000001000001"),
        ("\\p{Nd}", "", "", "00110000000000000001000001"),
        ("\\p{Any}", "", "", "11111111111101111111111111"),
        ("\\p{ASCII}", "", "", "11100011001101011011111101"),
        (
            "\\p{Foo}",
            "invalid character class range",
            "error parsing regexp: invalid character class range: `\\p{Foo}`",
            "",
        ),
        (
            "\\p{Alphabetic}",
            "invalid character class range",
            "error parsing regexp: invalid character class range: `\\p{Alphabetic}`",
            "",
        ),
        ("\\pZ", "", "", "00000110000000000100000000"),
        (
            "\\p",
            "invalid character class range",
            "error parsing regexp: invalid character class range: `\\p`",
            "",
        ),
        ("[[:alpha:]]+", "", "", "11100011001101011001110101"),
        ("[[:^digit:]]", "", "", "11111111111101111111111111"),
        (
            "[[:foo:]]",
            "invalid character class range",
            "error parsing regexp: invalid character class range: `[:foo:]`",
            "",
        ),
        ("[[:space:]]", "", "", "00000011000000000010011101"),
        ("[\\d\\s]", "", "", "00100011000000000001011101"),
        ("[^\\w]", "", "", "00011111110100111111011111"),
        ("[\\p{Greek}a]", "", "", "10100010001001110001000110"),
        ("[a-]", "", "", "10100010001001010001000100"),
        ("[]a]", "", "", "10100010001001010001000100"),
        ("[^]a]", "", "", "11111111111100111111111111"),
        ("[a-b-c]", "", "", "10100010001101010001110100"),
        (
            "[z-a]",
            "invalid character class range",
            "error parsing regexp: invalid character class range: `z-a`",
            "",
        ),
        ("[a", "missing closing ]", "error parsing regexp: missing closing ]: `[a`", ""),
        ("[[]", "", "", "00000000000000000000000000"),
        ("[a&&b]", "", "", "10100010001101010001110100"),
        ("[a~~b]", "", "", "10100010001101010001110100"),
        ("\\Qa.b\\E", "", "", "00000000000000010000000000"),
        ("\\Qa.b", "", "", "00000000000000010000000000"),
        ("x\\Q*+\\Ey", "", "", "00000000000000001000000000"),
        (
            "a(?=b)",
            "invalid or unsupported Perl syntax",
            "error parsing regexp: invalid or unsupported Perl syntax: `(?=`",
            "",
        ),
        (
            "a(?!b)",
            "invalid or unsupported Perl syntax",
            "error parsing regexp: invalid or unsupported Perl syntax: `(?!`",
            "",
        ),
        ("(?<=a)b", "invalid named capture", "error parsing regexp: invalid named capture: `(?<=a)b`", ""),
        ("(?<!a)b", "invalid named capture", "error parsing regexp: invalid named capture: `(?<!a)b`", ""),
        ("(a)\\1", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\1`", ""),
        ("\\1", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\1`", ""),
        ("\\k<n>", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\k`", ""),
        ("(?P<n>a)", "", "", "10100010001001010001000100"),
        ("(?<n>a)", "", "", "10100010001001010001000100"),
        (
            "(?'n'a)",
            "invalid or unsupported Perl syntax",
            "error parsing regexp: invalid or unsupported Perl syntax: `(?'`",
            "",
        ),
        ("(?P<n!>a)", "invalid named capture", "error parsing regexp: invalid named capture: `(?P<n!>`", ""),
        ("(?P<1>a)", "", "", "10100010001001010001000100"),
        ("(?P<n>a)(?P<n>b)", "", "", "10000000000000000000000100"),
        ("(?P<n", "invalid named capture", "error parsing regexp: invalid named capture: `(?P<n`", ""),
        ("a{1001}", "invalid repeat count", "error parsing regexp: invalid repeat count: `{1001}`", ""),
        ("a{1000}", "", "", "00000000000000000000000000"),
        ("a{2,1}", "invalid repeat count", "error parsing regexp: invalid repeat count: `{2,1}`", ""),
        ("a{,5}", "", "", "00000000000000000001000000"),
        ("a{", "", "", "00000000000000000001000000"),
        ("a{1", "", "", "00000000000000000000000000"),
        (
            "{1}",
            "missing argument to repetition operator",
            "error parsing regexp: missing argument to repetition operator: `{1}`",
            "",
        ),
        ("a{01}", "", "", "00000000000000000000000000"),
        ("(a{100}){100}", "invalid repeat count", "error parsing regexp: invalid repeat count: `{100}`", ""),
        ("(a{10}){10}", "", "", "00000000000000000000000000"),
        (
            "a**",
            "invalid nested repetition operator",
            "error parsing regexp: invalid nested repetition operator: `**`",
            "",
        ),
        (
            "a++",
            "invalid nested repetition operator",
            "error parsing regexp: invalid nested repetition operator: `++`",
            "",
        ),
        (
            "a*+",
            "invalid nested repetition operator",
            "error parsing regexp: invalid nested repetition operator: `*+`",
            "",
        ),
        (
            "a?*",
            "invalid nested repetition operator",
            "error parsing regexp: invalid nested repetition operator: `?*`",
            "",
        ),
        (
            "a{2}{3}",
            "invalid nested repetition operator",
            "error parsing regexp: invalid nested repetition operator: `{2}{3}`",
            "",
        ),
        ("a*?", "", "", "11111111111111111111111111"),
        ("a+?", "", "", "10100010001001010001000100"),
        (
            "*a",
            "missing argument to repetition operator",
            "error parsing regexp: missing argument to repetition operator: `*`",
            "",
        ),
        (
            "a|*",
            "missing argument to repetition operator",
            "error parsing regexp: missing argument to repetition operator: `*`",
            "",
        ),
        (
            "(*)",
            "missing argument to repetition operator",
            "error parsing regexp: missing argument to repetition operator: `*`",
            "",
        ),
        ("^*", "", "", "11111111111111111111111111"),
        ("a(?i)*", "", "", "11111111111111111111111111"),
        (
            "(?i)*",
            "missing argument to repetition operator",
            "error parsing regexp: missing argument to repetition operator: `*`",
            "",
        ),
        ("$+", "", "", "11111111111111111111111111"),
        ("(", "missing closing )", "error parsing regexp: missing closing ): `(`", ""),
        (")", "unexpected )", "error parsing regexp: unexpected ): `)`", ""),
        ("a)", "unexpected )", "error parsing regexp: unexpected ): `a)`", ""),
        ("(a", "missing closing )", "error parsing regexp: missing closing ): `(a`", ""),
        ("((a)", "missing closing )", "error parsing regexp: missing closing ): `((a)`", ""),
        (
            "a\\",
            "trailing backslash at end of expression",
            "error parsing regexp: trailing backslash at end of expression: ``",
            "",
        ),
        ("\\q", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\q`", ""),
        ("\\_", "", "", "00000000001000000000000000"),
        ("\\<", "", "", "00000000000000000000000000"),
        ("\\>", "", "", "00000000000000000000000000"),
        ("\\%", "", "", "00000000000000000000000000"),
        ("\\C", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\C`", ""),
        ("\\Z", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\Z`", ""),
        ("\\z", "", "", "11111111111111111111111111"),
        ("\\A", "", "", "11111111111111111111111111"),
        ("\\x41", "", "", "01000000000000000000000100"),
        ("\\x{263a}", "", "", "00000000000000000000000000"),
        (
            "\\x{110000}",
            "invalid escape sequence",
            "error parsing regexp: invalid escape sequence: `\\x{110000`",
            "",
        ),
        ("\\x4", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\x4`", ""),
        ("\\x", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\x`", ""),
        ("\\0", "", "", "00000000000000000000000000"),
        ("\\012", "", "", "00000001000000000000010101"),
        ("\\8", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\8`", ""),
        ("\\a\\f\\t\\n\\r\\v", "", "", "00000000000000000000000000"),
        ("\\e", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\e`", ""),
        (
            "(?x)a b",
            "invalid or unsupported Perl syntax",
            "error parsing regexp: invalid or unsupported Perl syntax: `(?x`",
            "",
        ),
        (
            "(?u)a",
            "invalid or unsupported Perl syntax",
            "error parsing regexp: invalid or unsupported Perl syntax: `(?u`",
            "",
        ),
        ("(?s).", "", "", "11111111111101111111111111"),
        ("(?m)^a$", "", "", "00000000000000000000000000"),
        ("(?U)a+", "", "", "10100010001001010001000100"),
        ("(?i-s:a.)", "", "", "11100010001001010001000100"),
        (
            "(?-)a",
            "invalid or unsupported Perl syntax",
            "error parsing regexp: invalid or unsupported Perl syntax: `(?-)`",
            "",
        ),
        (
            "(?i-)a",
            "invalid or unsupported Perl syntax",
            "error parsing regexp: invalid or unsupported Perl syntax: `(?i-)`",
            "",
        ),
        ("(?)", "", "", "11111111111111111111111111"),
        (
            "(?#c)",
            "invalid or unsupported Perl syntax",
            "error parsing regexp: invalid or unsupported Perl syntax: `(?#`",
            "",
        ),
        ("(?:a|b)+", "", "", "10100010001101010001110100"),
        ("a|", "", "", "11111111111111111111111111"),
        ("|a", "", "", "11111111111111111111111111"),
        ("()", "", "", "11111111111111111111111111"),
        ("(?:)", "", "", "11111111111111111111111111"),
        ("(?i)(?-i)a", "", "", "10100010001001010001000100"),
        ("x(?i:y)z", "", "", "00000000000000000000000000"),
        ("[\\b]", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\b`", ""),
        ("[\\Q]", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\Q`", ""),
        ("\\B*", "", "", "11111111111111111111111111"),
        ("a{2,}", "", "", "00000000000001000000000000"),
        (".{3}", "", "", "11000010001101011001101100"),
        ("h\u{e9}llo", "", "", "00000000000000000000000000"),
        ("[\u{e9}-\u{fc}]", "", "", "00001000000100000000000000"),
        ("\\p{Lc}", "", "", "11101011111101111001110111"),
        ("\\pC", "", "", "00000001000000000010011101"),
        ("\\p{Old_Italic}", "", "", "00000000000000000000000000"),
        ("\\p{olditalic}", "", "", "00000000000000000000000000"),
        ("\\b", "", "", "11100011001101011001110101"),
        ("^\\w+@\\w+\\.\\w+$", "", "", "00000000000000000000000000"),
        ("[\\D]", "", "", "11111111111101111111111111"),
        ("[^\\D]", "", "", "00100000000000000001000001"),
        ("[\\S\\s]", "", "", "11111111111101111111111111"),
        ("(?i)[^k]", "", "", "11111111101101111111111111"),
        ("(?i)\\W", "", "", "00011111000100111111011111"),
        ("(?i)[[:upper:]]", "", "", "11100011111101011001110101"),
        ("[[:word:]]", "", "", "11100011001101011001110101"),
        ("\\pL{3}", "", "", "11000000001101000000100100"),
        (
            "((((a{10}){10}){10}){10})",
            "invalid repeat count",
            "error parsing regexp: invalid repeat count: `{10}`",
            "",
        ),
        ("(?:a{2}){501}", "invalid repeat count", "error parsing regexp: invalid repeat count: `{501}`", ""),
        (
            "https://a.com/(?!v1).*",
            "invalid or unsupported Perl syntax",
            "error parsing regexp: invalid or unsupported Perl syntax: `(?!`",
            "",
        ),
        (".*/users/\\d+", "", "", "00000000000000000000000000"),
        ("([", "missing closing ]", "error parsing regexp: missing closing ]: `[`", ""),
        ("a.*", "", "", "10100010001001010001000100"),
        ("\\bber", "", "", "00000000000100000000100000"),
        ("ber\\b", "", "", "00000000000100000000100000"),
        ("\\Bber", "", "", "00000000000000000000000000"),
        ("(?i)\\p{Lu}", "", "", "11101011111101111001110111"),
        ("(?i)\\p{Latin}", "", "", "11101011111101011001110101"),
        ("(?i)[\\p{Latin}]", "", "", "11101011111101011001110101"),
        ("(?i)[a\\p{Latin}]", "", "", "11101011111101011001110101"),
        ("\\P{^Greek}", "", "", "00000000000000100000000010"),
        ("[\\P{L}]", "", "", "00110111001000011111011101"),
        ("\\p{Assigned}", "", "", "11111111111101111111111111"),
        ("[^\\n]", "", "", "11111111111101111111111111"),
        ("(?m)^b", "", "", "00000000000000000000110000"),
        ("(?m)a$", "", "", "00000000000001000000000000"),
        ("$", "", "", "11111111111111111111111111"),
        ("(?s:.)", "", "", "11111111111101111111111111"),
        ("x{2}?", "", "", "00000000000000000000000000"),
        ("(?i)\\bK", "", "", "00000000000000000000000000"),
        ("\\x{FFFF}", "", "", "00000000000000000000000000"),
        ("[\\x{100}-\\x{200}]", "", "", "00000000100000000000000000"),
        ("(?:a{1000}){2}", "invalid repeat count", "error parsing regexp: invalid repeat count: `{2}`", ""),
        (
            "a{1000}{2}",
            "invalid nested repetition operator",
            "error parsing regexp: invalid nested repetition operator: `{1000}{2}`",
            "",
        ),
        ("(?U)a+?", "", "", "10100010001001010001000100"),
        ("(?i)\u{17f}", "", "", "00000000100000000000000000"),
        ("[[:^alpha:]]", "", "", "00111111111100111111011111"),
        (
            "[[:^^alpha:]]",
            "invalid character class range",
            "error parsing regexp: invalid character class range: `[:^^alpha:]`",
            "",
        ),
        ("[[:alpha]", "", "", "10100010001001010001000100"),
        ("[a-\\d]", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\d`", ""),
        ("[\\d-z]", "", "", "00100000000000000001000001"),
        ("\\x{D800}", "", "", "00000000000000000000000000"),
        ("[\\x{D7FF}-\\x{E000}]", "", "", "00000000000000000000000000"),
        ("(?i)\\p{Greek}", "", "", "00000000000000100000000010"),
        ("\\pN+", "", "", "00110000000000000001000001"),
        ("\\p{Han}", "", "", "00000000000000000000000000"),
        ("\\p{Cs}", "", "", "00000000000000000000000000"),
        ("\\p{Zs}", "", "", "00000110000000000000000000"),
        ("(?i)[^\\p{Lu}]", "", "", "00110111001000011111011101"),
        ("(?P<>a)", "invalid named capture", "error parsing regexp: invalid named capture: `(?P<>`", ""),
        ("(?<a-b>x)", "invalid named capture", "error parsing regexp: invalid named capture: `(?<a-b>`", ""),
        ("\\b{start}", "", "", "00000000000000000000000000"),
        (
            "[a--b]",
            "invalid character class range",
            "error parsing regexp: invalid character class range: `a--`",
            "",
        ),
        ("(?i)ABC|abd", "", "", "11000000000000000000000100"),
        ("a|b|c", "", "", "10100010001101010001110100"),
        ("[a]|b", "", "", "10100010001101010001110100"),
        ("(?i)[k]", "", "", "00000000010000000000000000"),
        ("(a|b)*?c", "", "", "10000000000000000000000100"),
        ("(?:)*", "", "", "11111111111111111111111111"),
        ("(|a)+", "", "", "11111111111111111111111111"),
        (".|\\n", "", "", "11111111111101111111111111"),
        ("x|.", "", "", "11111111111101111111111111"),
        ("\\Q\\E", "", "", "11111111111111111111111111"),
        ("a(?:b|)c", "", "", "10000000000000000000000100"),
        ("(?s)a.b", "", "", "00000010000000010000000000"),
        ("(?i:A)b", "", "", "10000000000000000000000100"),
        ("\\pZ{2}", "", "", "00000000000000000000000000"),
        ("\\0012", "", "", "00000000000000000000000000"),
        ("\\1a", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\1`", ""),
        ("[\\0-\\7]", "invalid escape sequence", "error parsing regexp: invalid escape sequence: `\\7`", ""),
        ("\\x{41}{2}", "", "", "00000000000000000000000000"),
        ("[\\x41-\\x5A]+", "", "", "01000000000000000000000100"),
        ("(?im)^ABC$", "", "", "11000000000000000000000100"),
    ];

    /// Go's verdict for one pattern of GO_CASES: (pattern, error code text, error text, one
    /// '1' or '0' per GO_INPUTS entry for MatchString).
    fn check_case(pattern: &str, code: &str, text: &str, matches: &str) -> Option<String> {
        std::panic::catch_unwind(|| check_case_or_panic(pattern, code, text, matches))
            .err()
            .map(|e| e.downcast_ref::<String>().cloned().unwrap_or_default())
    }

    fn check_case_or_panic(pattern: &str, code: &str, text: &str, matches: &str) {
        let got_code = error_code(pattern).map(|c| c.text()).unwrap_or("");
        assert_eq!(got_code, code, "error_code({pattern:?})");
        assert_eq!(go_error_text(pattern).unwrap_or_default(), text, "go_error_text({pattern:?})");
        match compile(pattern) {
            Err(e) => {
                assert!(!code.is_empty(), "compile({pattern:?}) failed where Go compiles: {e}");
                assert_eq!(e.to_string(), text, "compile({pattern:?}) error");
            }
            Ok(re) => {
                assert!(code.is_empty(), "compile({pattern:?}) compiled where Go fails with {text}");
                let got: String =
                    GO_INPUTS.iter().map(|input| if re.is_match(input) { '1' } else { '0' }).collect();
                assert_eq!(got, matches, "matches of {pattern:?} (regex {})", re.as_str());
            }
        }
    }

    #[test]
    fn agrees_with_go() {
        let failures: Vec<String> = GO_CASES
            .iter()
            .filter_map(|(p, code, text, matches)| check_case(p, code, text, matches))
            .collect();
        assert!(
            failures.is_empty(),
            "{} of {} cases differ from Go:\n{}",
            failures.len(),
            GO_CASES.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn nesting_depth() {
        let deep = format!("{}a{}", "(".repeat(1001), ")".repeat(1001));
        assert_eq!(error_code(&deep), Some(GoRegexErrorCode::ErrNestingDepth));
        assert_eq!(
            go_error_text(&deep),
            Some(format!("error parsing regexp: expression nests too deeply: `{deep}`"))
        );
        let limit = format!("{}a{}", "(".repeat(999), ")".repeat(999));
        assert!(compile(&limit).is_ok_and(|re| re.is_match("a")));
        let over = format!("{}a{}", "(".repeat(1000), ")".repeat(1000));
        assert_eq!(error_code(&over), Some(GoRegexErrorCode::ErrNestingDepth));
        let groups = format!("{}a{}", "(?:".repeat(1001), ")".repeat(1001));
        assert!(compile(&groups).is_ok_and(|re| re.is_match("abc") && !re.is_match("x")));
        let stars = format!("a(?:a*){}a*{}", "(".repeat(500), ")*".repeat(500));
        assert_eq!(error_code(&stars), Some(GoRegexErrorCode::ErrNestingDepth));
    }

    #[test]
    fn expression_too_large() {
        let large = |body: &str| format!("(?:{body}){{1000}}");
        assert_eq!(error_code(&large(&"x\\d".repeat(2000))), Some(GoRegexErrorCode::ErrLarge));
        assert_eq!(error_code(&large(&"x\\d".repeat(1500))), None);
        assert_eq!(error_code(&large(&"ab".repeat(2000))), Some(GoRegexErrorCode::ErrLarge));
        assert_eq!(error_code(&large(&"x".repeat(3355))), None);
        assert_eq!(error_code(&large(&"x".repeat(3356))), Some(GoRegexErrorCode::ErrLarge));
        assert_eq!(error_code(&format!("{}{{1000}}", "x".repeat(4000))), None);
        assert_eq!(error_code(&format!("(?:{})*", "x".repeat(4000))), None);
        let text = go_error_text(&large(&"x".repeat(3356))).unwrap_or_default();
        assert!(text.starts_with("error parsing regexp: expression too large: `(?:xxx"), "{text}");
    }

    #[test]
    fn error_code_texts() {
        assert_eq!(GoRegexErrorCode::ErrInvalidEscape.text(), "invalid escape sequence");
        assert_eq!(GoRegexErrorCode::ErrInvalidUtf8.text(), "invalid UTF-8");
        assert_eq!(GoRegexErrorCode::ErrInternalError.text(), "regexp/syntax: internal error");
        assert_eq!(GoRegexErrorCode::ErrInvalidCharClass.text(), "invalid character class");
        assert_eq!(GoRegexErrorCode::ErrLarge.text(), "expression too large");
    }
}
