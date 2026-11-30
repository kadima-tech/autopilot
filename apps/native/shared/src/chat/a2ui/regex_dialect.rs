//! The A2UI regex dialect: a portable subset of ECMAScript `Pattern` syntax in
//! Unicode mode with no flags, a static safety check, and a bounded
//! backtracking matcher. Used by the basic catalog's `regex` function.
//!
//! Spec: "The `regex` function" in the A2UI v1.0 protocol document. Patterns
//! longer than 256 code points, or that could backtrack catastrophically, are
//! rejected before matching; a value longer than 4,096 code points never
//! matches.

use std::cell::Cell;

/// A pattern the dialect does not allow, or one that is unsafe to run.
pub type PatternError = String;

pub const MAX_PATTERN: usize = 256;
pub const MAX_VALUE: usize = 4096;
const STEP_BUDGET: u64 = 2_000_000;
const MAX_CODE_POINT: u32 = 0x10FFFF;

/// Sorted, non-overlapping inclusive ranges of code points.
#[derive(Debug, Clone, Default, PartialEq)]
struct CharSet(Vec<(u32, u32)>);

impl CharSet {
    fn of(ranges: &[(u32, u32)]) -> Self {
        let mut set = Self(ranges.to_vec());
        set.normalise();
        set
    }

    fn normalise(&mut self) {
        self.0.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::new();
        for &(lo, hi) in &self.0 {
            match merged.last_mut() {
                Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
                _ => merged.push((lo, hi)),
            }
        }
        self.0 = merged;
    }

    fn union(&mut self, other: &CharSet) {
        self.0.extend_from_slice(&other.0);
        self.normalise();
    }

    fn negate(&self) -> CharSet {
        let mut out = Vec::new();
        let mut next = 0u32;
        for &(lo, hi) in &self.0 {
            if lo > next {
                out.push((next, lo - 1));
            }
            next = hi.saturating_add(1);
        }
        if next <= MAX_CODE_POINT {
            out.push((next, MAX_CODE_POINT));
        }
        CharSet(out)
    }

    fn contains(&self, c: char) -> bool {
        let c = c as u32;
        self.0.iter().any(|&(lo, hi)| lo <= c && c <= hi)
    }

    fn overlaps(&self, other: &CharSet) -> bool {
        self.0
            .iter()
            .any(|&(a, b)| other.0.iter().any(|&(c, d)| a <= d && c <= b))
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn digits() -> CharSet {
    CharSet::of(&[(0x30, 0x39)])
}

fn word() -> CharSet {
    CharSet::of(&[(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)])
}

fn space() -> CharSet {
    CharSet::of(&[
        (0x09, 0x0D),
        (0x20, 0x20),
        (0xA0, 0xA0),
        (0x1680, 0x1680),
        (0x2000, 0x200A),
        (0x2028, 0x2029),
        (0x202F, 0x202F),
        (0x205F, 0x205F),
        (0x3000, 0x3000),
        (0xFEFF, 0xFEFF),
    ])
}

fn line_terminators() -> CharSet {
    CharSet::of(&[(0x0A, 0x0A), (0x0D, 0x0D), (0x2028, 0x2029)])
}

#[derive(Debug, Clone)]
enum Node {
    Empty,
    Set(CharSet),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Group(Box<Node>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: Option<u32>,
        lazy: bool,
    },
    Start,
    End,
    Boundary(bool),
    Look { negative: bool, node: Box<Node> },
}

struct Parser {
    chars: Vec<char>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn starts_with(&self, s: &str) -> bool {
        s.chars().enumerate().all(|(i, c)| self.chars.get(self.at + i) == Some(&c))
    }

    fn alternation(&mut self) -> Result<Node, PatternError> {
        let mut branches = vec![self.sequence()?];
        while self.eat('|') {
            branches.push(self.sequence()?);
        }
        Ok(if branches.len() == 1 {
            branches.pop().unwrap()
        } else {
            Node::Alt(branches)
        })
    }

    fn sequence(&mut self) -> Result<Node, PatternError> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom()?;
            items.push(self.quantified(atom)?);
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().unwrap(),
            _ => Node::Seq(items),
        })
    }

    fn quantified(&mut self, atom: Node) -> Result<Node, PatternError> {
        let (min, max) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                let save = self.at;
                self.at += 1;
                let Some(min) = self.number() else {
                    self.at = save;
                    return Err("a lone `{` is not allowed".into());
                };
                let max = if self.eat(',') {
                    if self.peek() == Some('}') {
                        None
                    } else {
                        Some(self.number().ok_or("bad quantifier")?)
                    }
                } else {
                    Some(min)
                };
                if self.peek() != Some('}') {
                    return Err("bad quantifier".into());
                }
                if max.is_some_and(|max| max < min) {
                    return Err("quantifier bounds are out of order".into());
                }
                self.at -= 0;
                (min, max)
            }
            _ => return Ok(atom),
        };
        self.at += 1;
        if matches!(atom, Node::Start | Node::End | Node::Boundary(_) | Node::Look { .. }) {
            return Err("an assertion cannot be quantified".into());
        }
        let lazy = self.eat('?');
        Ok(Node::Repeat {
            node: Box::new(atom),
            min,
            max,
            lazy,
        })
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        if start == self.at {
            return None;
        }
        self.chars[start..self.at].iter().collect::<String>().parse().ok()
    }

    fn atom(&mut self) -> Result<Node, PatternError> {
        let c = self.peek().ok_or("unexpected end of pattern")?;
        self.at += 1;
        Ok(match c {
            '^' => Node::Start,
            '$' => Node::End,
            '.' => Node::Set(line_terminators().negate()),
            '(' => {
                if self.starts_with("?<=") || self.starts_with("?<!") {
                    return Err("lookbehind is not allowed".into());
                }
                if self.starts_with("?<") {
                    return Err("named groups are not allowed".into());
                }
                let node = if self.starts_with("?:") {
                    self.at += 2;
                    let inner = self.alternation()?;
                    Node::Group(Box::new(inner))
                } else if self.starts_with("?=") || self.starts_with("?!") {
                    let negative = self.chars[self.at + 1] == '!';
                    self.at += 2;
                    let inner = self.alternation()?;
                    Node::Look {
                        negative,
                        node: Box::new(inner),
                    }
                } else if self.peek() == Some('?') {
                    return Err("inline flags are not allowed".into());
                } else {
                    let inner = self.alternation()?;
                    Node::Group(Box::new(inner))
                };
                if !self.eat(')') {
                    return Err("unclosed group".into());
                }
                node
            }
            '[' => self.class()?,
            '\\' => self.escape(false)?,
            '*' | '+' | '?' => return Err("nothing to repeat".into()),
            '{' => return Err("a lone `{` is not allowed".into()),
            '}' | ']' | ')' => return Err(format!("unexpected `{c}`")),
            c => Node::Set(CharSet::of(&[(c as u32, c as u32)])),
        })
    }

    fn class(&mut self) -> Result<Node, PatternError> {
        let negate = self.eat('^');
        let mut set = CharSet::default();
        loop {
            let c = self.peek().ok_or("unclosed character class")?;
            if c == ']' {
                self.at += 1;
                break;
            }
            let lo = self.class_atom()?;
            if self.peek() == Some('-') && self.chars.get(self.at + 1).is_some_and(|c| *c != ']') {
                self.at += 1;
                let hi = self.class_atom()?;
                match (lo, hi) {
                    (ClassAtom::One(a), ClassAtom::One(b)) => {
                        if a > b {
                            return Err("class range is out of order".into());
                        }
                        set.union(&CharSet::of(&[(a, b)]));
                    }
                    _ => return Err("a class escape cannot be a range end".into()),
                }
            } else {
                match lo {
                    ClassAtom::One(a) => set.union(&CharSet::of(&[(a, a)])),
                    ClassAtom::Set(s) => set.union(&s),
                }
            }
        }
        Ok(Node::Set(if negate { set.negate() } else { set }))
    }

    fn class_atom(&mut self) -> Result<ClassAtom, PatternError> {
        let c = self.peek().ok_or("unclosed character class")?;
        self.at += 1;
        if c != '\\' {
            return Ok(ClassAtom::One(c as u32));
        }
        match self.escape(true)? {
            Node::Set(set) => {
                if set.0.len() == 1 && set.0[0].0 == set.0[0].1 {
                    Ok(ClassAtom::One(set.0[0].0))
                } else {
                    Ok(ClassAtom::Set(set))
                }
            }
            _ => Err("bad escape in class".into()),
        }
    }

    /// The escape after a `\`. `in_class` makes `\b` a backspace and allows `\-`.
    fn escape(&mut self, in_class: bool) -> Result<Node, PatternError> {
        let c = self.peek().ok_or("a pattern cannot end with `\\`")?;
        self.at += 1;
        let one = |code: u32| Node::Set(CharSet::of(&[(code, code)]));
        Ok(match c {
            'd' => Node::Set(digits()),
            'D' => Node::Set(digits().negate()),
            'w' => Node::Set(word()),
            'W' => Node::Set(word().negate()),
            's' => Node::Set(space()),
            'S' => Node::Set(space().negate()),
            'b' if in_class => one(8),
            'b' => Node::Boundary(true),
            'B' if !in_class => Node::Boundary(false),
            't' => one(9),
            'n' => one(10),
            'v' => one(11),
            'f' => one(12),
            'r' => one(13),
            '0' => {
                if self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    return Err("legacy octal escapes are not allowed".into());
                }
                one(0)
            }
            '1'..='9' => return Err("backreferences are not allowed".into()),
            'k' => return Err("named backreferences are not allowed".into()),
            'p' | 'P' => return Err("unicode property escapes are not allowed".into()),
            'c' => return Err("`\\cX` control escapes are not allowed".into()),
            'x' => one(self.hex(2)?),
            'u' => {
                if self.eat('{') {
                    let start = self.at;
                    while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                        self.at += 1;
                    }
                    let digits: String = self.chars[start..self.at].iter().collect();
                    if digits.is_empty() || !self.eat('}') {
                        return Err("bad `\\u{…}` escape".into());
                    }
                    let code = u32::from_str_radix(&digits, 16).map_err(|_| "bad `\\u{…}` escape")?;
                    if code > MAX_CODE_POINT {
                        return Err("code point out of range".into());
                    }
                    one(code)
                } else {
                    one(self.hex(4)?)
                }
            }
            '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '/' => {
                one(c as u32)
            }
            '-' if in_class => one('-' as u32),
            other => return Err(format!("`\\{other}` is not a valid escape")),
        })
    }

    fn hex(&mut self, digits: usize) -> Result<u32, PatternError> {
        let end = self.at + digits;
        let text: String = self
            .chars
            .get(self.at..end)
            .ok_or("bad hex escape")?
            .iter()
            .collect();
        self.at = end;
        u32::from_str_radix(&text, 16).map_err(|_| "bad hex escape".to_owned())
    }
}

enum ClassAtom {
    One(u32),
    Set(CharSet),
}

fn parse(pattern: &str) -> Result<Node, PatternError> {
    let mut parser = Parser {
        chars: pattern.chars().collect(),
        at: 0,
    };
    let node = parser.alternation()?;
    if parser.at != parser.chars.len() {
        return Err("unbalanced `)`".into());
    }
    Ok(node)
}

// ---- static safety check ---------------------------------------------------

/// Whether the node can match the empty string.
fn nullable(node: &Node) -> bool {
    match node {
        Node::Empty | Node::Start | Node::End | Node::Boundary(_) | Node::Look { .. } => true,
        Node::Set(_) => false,
        Node::Seq(items) => items.iter().all(nullable),
        Node::Alt(items) => items.iter().any(nullable),
        Node::Group(inner) => nullable(inner),
        Node::Repeat { node, min, .. } => *min == 0 || nullable(node),
    }
}

/// A zero-width assertion.
fn assertion(node: &Node) -> bool {
    matches!(node, Node::Start | Node::End | Node::Boundary(_) | Node::Look { .. })
}

/// The characters a node can start a match with.
fn first(node: &Node) -> CharSet {
    match node {
        Node::Set(set) => set.clone(),
        Node::Seq(items) => {
            let mut out = CharSet::default();
            for item in items {
                out.union(&first(item));
                if !nullable(item) {
                    break;
                }
            }
            out
        }
        Node::Alt(items) => {
            let mut out = CharSet::default();
            items.iter().for_each(|item| out.union(&first(item)));
            out
        }
        Node::Group(inner) => first(inner),
        Node::Repeat { node, .. } => first(node),
        _ => CharSet::default(),
    }
}

/// Every character the node can consume.
fn chars_of(node: &Node) -> CharSet {
    match node {
        Node::Set(set) => set.clone(),
        Node::Seq(items) | Node::Alt(items) => {
            let mut out = CharSet::default();
            items.iter().for_each(|item| out.union(&chars_of(item)));
            out
        }
        Node::Group(inner) => chars_of(inner),
        Node::Repeat { node, .. } => chars_of(node),
        _ => CharSet::default(),
    }
}

fn has_unbounded(node: &Node) -> bool {
    match node {
        Node::Repeat { node, max, .. } => max.is_none() || has_unbounded(node),
        Node::Seq(items) | Node::Alt(items) => items.iter().any(has_unbounded),
        Node::Group(inner) => has_unbounded(inner),
        Node::Look { node, .. } => has_unbounded(node),
        _ => false,
    }
}

/// Unwrap groups that hold exactly one thing.
fn unwrap_groups(node: &Node) -> &Node {
    match node {
        Node::Group(inner) => unwrap_groups(inner),
        other => other,
    }
}

/// The set an unbounded-quantified atom repeats, if `node` is one.
fn unbounded_atom(node: &Node) -> Option<CharSet> {
    match unwrap_groups(node) {
        Node::Repeat { node, max: None, .. } => Some(chars_of(node)),
        _ => None,
    }
}

fn safety(node: &Node) -> Result<(), PatternError> {
    match node {
        Node::Repeat { node: inner, max, .. } => {
            if max.is_none_or(|m| m > 1) && has_unbounded(inner) {
                return Err("a repeated subexpression contains an unbounded quantifier".into());
            }
            if max.is_none() {
                if let Node::Alt(branches) = unwrap_groups(inner) {
                    for (i, a) in branches.iter().enumerate() {
                        let first_a = first(a);
                        if branches[i + 1..].iter().any(|b| first_a.overlaps(&first(b))) {
                            return Err("an unbounded quantifier applies to overlapping alternatives".into());
                        }
                    }
                }
            }
            safety(inner)
        }
        Node::Seq(items) => {
            let mut window: Vec<CharSet> = Vec::new();
            for item in items {
                let atom = unbounded_atom(item);
                if let Some(set) = &atom {
                    if window.iter().any(|seen| seen.overlaps(set) && !set.is_empty()) {
                        return Err("adjacent unbounded quantifiers overlap".into());
                    }
                }
                if assertion(item) || nullable(item) {
                    window.extend(atom);
                } else {
                    window = atom.into_iter().collect();
                }
                safety(item)?;
            }
            Ok(())
        }
        Node::Alt(items) => items.iter().try_for_each(safety),
        Node::Group(inner) => safety(inner),
        Node::Look { node, .. } => safety(node),
        _ => Ok(()),
    }
}

// ---- matcher -----------------------------------------------------------------

struct Matcher<'a> {
    input: &'a [char],
    steps: Cell<u64>,
}

impl Matcher<'_> {
    fn spend(&self) -> bool {
        let steps = self.steps.get() + 1;
        self.steps.set(steps);
        steps <= STEP_BUDGET
    }

    fn word_at(&self, ix: usize) -> bool {
        self.input.get(ix).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
    }

    fn run(&self, node: &Node, pos: usize, k: &dyn Fn(usize) -> bool) -> bool {
        if !self.spend() {
            return false;
        }
        match node {
            Node::Empty => k(pos),
            Node::Set(set) => self.input.get(pos).is_some_and(|c| set.contains(*c)) && k(pos + 1),
            Node::Seq(items) => self.seq(items, pos, k),
            Node::Alt(items) => items.iter().any(|item| self.run(item, pos, k)),
            Node::Group(inner) => self.run(inner, pos, k),
            Node::Start => pos == 0 && k(pos),
            Node::End => pos == self.input.len() && k(pos),
            Node::Boundary(want) => {
                let before = pos > 0 && self.word_at(pos - 1);
                (before != self.word_at(pos)) == *want && k(pos)
            }
            Node::Look { negative, node } => {
                let found = self.run(node, pos, &|_| true);
                found != *negative && k(pos)
            }
            Node::Repeat { node, min, max, lazy } => self.repeat(node, *min, *max, *lazy, 0, pos, k),
        }
    }

    fn seq(&self, items: &[Node], pos: usize, k: &dyn Fn(usize) -> bool) -> bool {
        match items.split_first() {
            None => k(pos),
            Some((head, rest)) => self.run(head, pos, &|p| self.seq(rest, p, k)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn repeat(
        &self,
        node: &Node,
        min: u32,
        max: Option<u32>,
        lazy: bool,
        count: u32,
        pos: usize,
        k: &dyn Fn(usize) -> bool,
    ) -> bool {
        let more = max.is_none_or(|max| count < max);
        let again = |this: &Self| {
            more && this.run(node, pos, &|p| {
                // An empty iteration past the minimum can only loop.
                (p != pos || count < min) && this.repeat(node, min, max, lazy, count + 1, p, k)
            })
        };
        if lazy {
            (count >= min && k(pos)) || again(self)
        } else {
            again(self) || (count >= min && k(pos))
        }
    }
}

/// A checked pattern, ready to match.
#[derive(Debug, Clone)]
pub struct Pattern(Node);

impl Pattern {
    /// Parse `pattern` in the dialect and apply the safety check.
    pub fn new(pattern: &str) -> Result<Self, PatternError> {
        if pattern.chars().count() > MAX_PATTERN {
            return Err(format!("the pattern is longer than {MAX_PATTERN} code points"));
        }
        let node = parse(pattern)?;
        safety(&node)?;
        Ok(Self(node))
    }

    /// Search semantics: whether the pattern matches anywhere in `value`.
    /// A value over 4,096 code points never matches. A match that runs past
    /// the step budget counts as no match.
    pub fn is_match(&self, value: &str) -> bool {
        let input: Vec<char> = value.chars().collect();
        if input.len() > MAX_VALUE {
            return false;
        }
        let matcher = Matcher {
            input: &input,
            steps: Cell::new(0),
        };
        (0..=input.len()).any(|start| matcher.run(&self.0, start, &|_| true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(pattern: &str, value: &str) -> bool {
        Pattern::new(pattern).unwrap().is_match(value)
    }

    #[test]
    fn matches_with_search_semantics() {
        assert!(matches(r"^[a-z]+@[a-z]+\.com$", "ada@example.com"));
        assert!(!matches(r"^[a-z]+@[a-z]+\.com$", "ada@example.org"));
        assert!(matches(r"^(?=.*\d).{8,}$", "password1"));
        assert!(!matches(r"^(?=.*\d).{8,}$", "password"));
        assert!(matches(r"\w+\s+\w+", "hello world"));
        assert!(matches("b+", "abbbc"));
        assert!(!matches("B", "b"));
    }

    #[test]
    fn dialect_details() {
        assert!(!matches("a.b", "a\nb"));
        assert!(!matches(r"^a$", "a\n"));
        assert!(!matches(r"^\w$", "é"));
        assert!(matches(r"\bfoo\b", "a foo b"));
        assert!(matches(r"^a{2,3}?$", "aaa"));
        assert!(matches(r"^(?:ab|cd)+$", "abcd"));
        assert!(matches(r"\x41B\u{43}", "ABC"));
        assert!(matches(r"^[^abc]$", "d"));
        assert!(matches(r"^a(?!b)", "ac"));
    }

    #[test]
    fn disallowed_syntax_is_an_error() {
        for pattern in [
            r"(\w)\1",
            r"(?<=a)b",
            r"(?<!a)b",
            r"(?<name>a)",
            r"\p{L}",
            r"\cA",
            r"\01",
            r"(?i)a",
            "(a",
            "a)",
            "[a",
            "*a",
            "a{",
            r"\q",
        ] {
            assert!(Pattern::new(pattern).is_err(), "{pattern} should be rejected");
        }
    }

    #[test]
    fn unsafe_patterns_are_rejected() {
        for pattern in [r"(a+)+$", r"(a|ab)*c", r"\d+\s*\d+", r"(a*){2,3}", &"a".repeat(257)] {
            assert!(Pattern::new(pattern).is_err(), "{pattern} should be rejected");
        }
        for pattern in [r"^[a-z]+@[a-z]+\.com$", r"^(?=.*\d).{8,}$", r"\w+\s+\w+", r"(ab)?c+", r"(a|b)*c"] {
            assert!(Pattern::new(pattern).is_ok(), "{pattern} should be accepted");
        }
    }

    #[test]
    fn a_long_value_never_matches() {
        let long = "a".repeat(MAX_VALUE + 1);
        assert!(!matches("a", &long));
        assert!(matches("a", &"a".repeat(MAX_VALUE)));
    }
}
