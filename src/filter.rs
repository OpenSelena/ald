use anyhow::{anyhow, Result};
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use crate::path_utils::{parse_range, RangeSpec};
use crate::postprocess::parse_iso_epoch;

#[derive(Debug, Clone, PartialEq)]
pub enum ExprVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    List(Vec<ExprVal>),
}

impl ExprVal {
    pub fn truthy(&self) -> bool {
        match self {
            ExprVal::Null => false,
            ExprVal::Bool(b) => *b,
            ExprVal::Num(n) => *n != 0.0,
            ExprVal::Str(s) => !s.is_empty(),
            ExprVal::List(items) => !items.is_empty(),
        }
    }

    fn as_num(&self) -> Option<f64> {
        match self {
            ExprVal::Num(n) => Some(*n),
            ExprVal::Str(s) => s.trim().parse::<f64>().ok(),
            ExprVal::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    fn as_str(&self) -> String {
        match self {
            ExprVal::Null => String::new(),
            ExprVal::Bool(b) => b.to_string(),
            ExprVal::Num(n) => {
                if n.fract() == 0.0 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
            ExprVal::Str(s) => s.clone(),
            ExprVal::List(list) => list.iter().map(ExprVal::as_str).collect::<Vec<_>>().join(" "),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Num(f64),
    Str(String),
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    RegexMatch,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    And,
    Or,
    Not,
    In,
}

fn tokenize(input: &str) -> Result<Vec<Tok>> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        match ch {
            '(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            '[' => {
                out.push(Tok::LBracket);
                i += 1;
            }
            ']' => {
                out.push(Tok::RBracket);
                i += 1;
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            '=' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push(Tok::Eq);
                    i += 2;
                } else if chars.get(i + 1) == Some(&'~') {
                    out.push(Tok::RegexMatch);
                    i += 2;
                } else {
                    return Err(anyhow!("unexpected '=' in filter expression (use '==')"));
                }
            }
            '!' if chars.get(i + 1) == Some(&'=') => {
                out.push(Tok::Ne);
                i += 2;
            }
            '<' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push(Tok::Le);
                    i += 2;
                } else {
                    out.push(Tok::Lt);
                    i += 1;
                }
            }
            '>' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push(Tok::Ge);
                    i += 2;
                } else {
                    out.push(Tok::Gt);
                    i += 1;
                }
            }
            '\'' | '"' => {
                let quote = ch;
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < chars.len() {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        let esc = match chars[i + 1] {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            other => other,
                        };
                        s.push(esc);
                        i += 2;
                    } else if chars[i] == quote {
                        closed = true;
                        i += 1;
                        break;
                    } else {
                        s.push(chars[i]);
                        i += 1;
                    }
                }
                if !closed {
                    return Err(anyhow!("unterminated string literal in filter"));
                }
                out.push(Tok::Str(s));
            }
            c if c.is_ascii_digit()
                || (c == '-' && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit())) =>
            {
                let start = i;
                if c == '-' {
                    i += 1;
                }
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                let raw: String = chars[start..i].iter().collect();
                let num = raw
                    .parse::<f64>()
                    .map_err(|_| anyhow!("invalid number '{raw}' in filter"))?;
                out.push(Tok::Num(num));
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '_' | '.'))
                {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                let tok = match word.as_str() {
                    "and" => Tok::And,
                    "or" => Tok::Or,
                    "not" => Tok::Not,
                    "in" => Tok::In,
                    _ => Tok::Ident(word),
                };
                out.push(tok);
            }
            other => return Err(anyhow!("unexpected character '{other}' in filter expression")),
        }
    }
    Ok(out)
}

struct Parser<'a> {
    toks: &'a [Tok],
    pos: usize,
    fields: &'a BTreeMap<String, String>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<&Tok> {
        let t = self.toks.get(self.pos);
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn parse_or(&mut self) -> Result<ExprVal> {
        let mut lhs = self.parse_and()?;
        while self.peek() == Some(&Tok::Or) {
            self.next();
            let rhs = self.parse_and()?;
            lhs = ExprVal::Bool(lhs.truthy() || rhs.truthy());
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<ExprVal> {
        let mut lhs = self.parse_not()?;
        while self.peek() == Some(&Tok::And) {
            self.next();
            let rhs = self.parse_not()?;
            lhs = ExprVal::Bool(lhs.truthy() && rhs.truthy());
        }
        Ok(lhs)
    }

    fn parse_not(&mut self) -> Result<ExprVal> {
        if self.peek() == Some(&Tok::Not) {
            self.next();
            let val = self.parse_not()?;
            return Ok(ExprVal::Bool(!val.truthy()));
        }
        self.parse_cmp()
    }

    fn parse_cmp(&mut self) -> Result<ExprVal> {
        let lhs = self.parse_primary()?;
        if self.peek() == Some(&Tok::Not) && self.toks.get(self.pos + 1) == Some(&Tok::In) {
            self.pos += 2;
            let rhs = self.parse_primary()?;
            return Ok(ExprVal::Bool(!eval_in(&lhs, &rhs)));
        }
        let op = match self.peek() {
            Some(Tok::Eq | Tok::Ne | Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge | Tok::In | Tok::RegexMatch) => {
                self.next().cloned()
            }
            _ => None,
        };
        let Some(op) = op else {
            return Ok(lhs);
        };
        let rhs = self.parse_primary()?;
        let res = match op {
            Tok::Eq => eval_eq(&lhs, &rhs),
            Tok::Ne => !eval_eq(&lhs, &rhs),
            Tok::Lt => eval_ord(&lhs, &rhs).is_some_and(|o| o.is_lt()),
            Tok::Le => eval_ord(&lhs, &rhs).is_some_and(|o| !o.is_gt()),
            Tok::Gt => eval_ord(&lhs, &rhs).is_some_and(|o| o.is_gt()),
            Tok::Ge => eval_ord(&lhs, &rhs).is_some_and(|o| !o.is_lt()),
            Tok::In => eval_in(&lhs, &rhs),
            Tok::RegexMatch => {
                let pat = rhs.as_str();
                let hay = lhs.as_str();
                Regex::new(&pat)
                    .map(|re| re.is_match(&hay))
                    .unwrap_or(false)
            }
            _ => false,
        };
        Ok(ExprVal::Bool(res))
    }

    fn parse_primary(&mut self) -> Result<ExprVal> {
        match self.next().cloned() {
            Some(Tok::Num(n)) => Ok(ExprVal::Num(n)),
            Some(Tok::Str(s)) => Ok(ExprVal::Str(s)),
            Some(Tok::Ident(name)) => {
                if self.peek() == Some(&Tok::LParen) {
                    self.next();
                    let mut args = Vec::new();
                    if self.peek() != Some(&Tok::RParen) {
                        loop {
                            args.push(self.parse_or()?);
                            if self.peek() == Some(&Tok::Comma) {
                                self.next();
                            } else {
                                break;
                            }
                        }
                    }
                    if self.next() != Some(&Tok::RParen) {
                        return Err(anyhow!("expected ')' after function call {name}"));
                    }
                    return eval_fn(&name, args);
                }
                match name.as_str() {
                    "True" | "true" => Ok(ExprVal::Bool(true)),
                    "False" | "false" => Ok(ExprVal::Bool(false)),
                    "None" | "none" | "null" => Ok(ExprVal::Null),
                    _ => {
                        let found = self
                            .fields
                            .get(&name)
                            .or_else(|| {
                                let underscored = name.replace('.', "_");
                                self.fields.get(&underscored)
                            });
                        Ok(match found {
                            Some(val) => ExprVal::Str(val.clone()),
                            None => ExprVal::Null,
                        })
                    }
                }
            }
            Some(Tok::LParen) => {
                if self.peek() == Some(&Tok::RParen) {
                    self.next();
                    return Ok(ExprVal::List(Vec::new()));
                }
                let first = self.parse_or()?;
                if self.peek() == Some(&Tok::Comma) {
                    let mut items = vec![first];
                    while self.peek() == Some(&Tok::Comma) {
                        self.next();
                        if self.peek() == Some(&Tok::RParen) {
                            break;
                        }
                        items.push(self.parse_or()?);
                    }
                    if self.next() != Some(&Tok::RParen) {
                        return Err(anyhow!("expected ')' after tuple literal"));
                    }
                    Ok(ExprVal::List(items))
                } else {
                    if self.next() != Some(&Tok::RParen) {
                        return Err(anyhow!("expected ')' in filter expression"));
                    }
                    Ok(first)
                }
            }
            Some(Tok::LBracket) => {
                let mut items = Vec::new();
                if self.peek() != Some(&Tok::RBracket) {
                    loop {
                        items.push(self.parse_or()?);
                        if self.peek() == Some(&Tok::Comma) {
                            self.next();
                            if self.peek() == Some(&Tok::RBracket) {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }
                if self.next() != Some(&Tok::RBracket) {
                    return Err(anyhow!("expected ']' after list literal"));
                }
                Ok(ExprVal::List(items))
            }
            _ => Err(anyhow!("unexpected token or end of filter expression")),
        }
    }
}

fn eval_fn(name: &str, args: Vec<ExprVal>) -> Result<ExprVal> {
    match name {
        "len" => {
            let arg = args.first().ok_or_else(|| anyhow!("len() expects 1 argument"))?;
            let count = match arg {
                ExprVal::Null => 0.0,
                ExprVal::Str(s) => s.chars().count() as f64,
                ExprVal::List(l) => l.len() as f64,
                ExprVal::Num(n) => n.to_string().len() as f64,
                ExprVal::Bool(b) => b.to_string().len() as f64,
            };
            Ok(ExprVal::Num(count))
        }
        "int" => {
            let arg = args.first().ok_or_else(|| anyhow!("int() expects 1 argument"))?;
            Ok(arg.as_num().map(|n| ExprVal::Num(n.trunc())).unwrap_or(ExprVal::Num(0.0)))
        }
        "str" => {
            let arg = args.first().ok_or_else(|| anyhow!("str() expects 1 argument"))?;
            Ok(ExprVal::Str(arg.as_str()))
        }
        "lower" => {
            let arg = args.first().ok_or_else(|| anyhow!("lower() expects 1 argument"))?;
            Ok(ExprVal::Str(arg.as_str().to_ascii_lowercase()))
        }
        "contains" => {
            if args.len() < 2 {
                return Err(anyhow!("contains(haystack, needle) expects 2 arguments"));
            }
            Ok(ExprVal::Bool(eval_in(&args[1], &args[0])))
        }
        "re_search" => {
            if args.len() < 2 {
                return Err(anyhow!("re_search(pattern, text) expects 2 arguments"));
            }
            let re = Regex::new(&args[0].as_str())?;
            Ok(ExprVal::Bool(re.is_match(&args[1].as_str())))
        }
        _ => Err(anyhow!("unsupported filter function: {name}")),
    }
}

fn eval_eq(lhs: &ExprVal, rhs: &ExprVal) -> bool {
    match (lhs, rhs) {
        (ExprVal::Null, ExprVal::Null) => true,
        (ExprVal::Null, ExprVal::Str(s)) | (ExprVal::Str(s), ExprVal::Null) => s.is_empty(),
        (ExprVal::Null, _) | (_, ExprVal::Null) => false,
        (ExprVal::Num(_), _) | (_, ExprVal::Num(_)) => {
            matches!((lhs.as_num(), rhs.as_num()), (Some(a), Some(b)) if (a - b).abs() < f64::EPSILON)
        }
        (ExprVal::Bool(a), ExprVal::Bool(b)) => a == b,
        _ => lhs.as_str() == rhs.as_str(),
    }
}

fn eval_ord(lhs: &ExprVal, rhs: &ExprVal) -> Option<std::cmp::Ordering> {
    if matches!(lhs, ExprVal::Null) || matches!(rhs, ExprVal::Null) {
        return None;
    }
    if matches!(lhs, ExprVal::Num(_)) || matches!(rhs, ExprVal::Num(_)) {
        if let (Some(a), Some(b)) = (lhs.as_num(), rhs.as_num()) {
            return a.partial_cmp(&b);
        }
        return None;
    }
    Some(lhs.as_str().cmp(&rhs.as_str()))
}

fn eval_in(needle: &ExprVal, haystack: &ExprVal) -> bool {
    match haystack {
        ExprVal::List(items) => items.iter().any(|item| eval_eq(needle, item)),
        ExprVal::Str(s) => {
            let n = needle.as_str();
            !n.is_empty() && s.contains(&n)
        }
        ExprVal::Null => false,
        _ => false,
    }
}

pub fn eval_expr(expr: &str, fields: &BTreeMap<String, String>) -> Result<bool> {
    let toks = tokenize(expr)?;
    if toks.is_empty() {
        return Ok(true);
    }
    let mut parser = Parser {
        toks: &toks,
        pos: 0,
        fields,
    };
    let result = parser.parse_or()?;
    if parser.pos < parser.toks.len() {
        return Err(anyhow!("unexpected trailing tokens in filter expression: {expr}"));
    }
    Ok(result.truthy())
}

pub fn parse_date_epoch(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(ts) = trimmed.parse::<i64>() {
        return Some(ts);
    }
    parse_iso_epoch(trimmed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateVerdict {
    Allow,
    Skip,
    StopExtraction,
}

pub fn check_date_bounds(date_str: &str, after: Option<i64>, before: Option<i64>) -> DateVerdict {
    if after.is_none() && before.is_none() {
        return DateVerdict::Allow;
    }
    let Some(item_ts) = parse_date_epoch(date_str) else {
        return DateVerdict::Allow;
    };
    if let Some(a) = after {
        if item_ts <= a {
            return DateVerdict::StopExtraction;
        }
    }
    if let Some(b) = before {
        if item_ts >= b {
            return DateVerdict::Skip;
        }
    }
    DateVerdict::Allow
}

#[derive(Debug, Clone)]
enum TagRulePart {
    Require(String),
    Forbid(String),
}

#[derive(Debug, Clone)]
pub struct TagFilter {
    whitelist: bool,
    simple: HashSet<String>,
    complex: Vec<Vec<TagRulePart>>,
}

impl TagFilter {
    pub fn parse(spec: &str, whitelist: bool) -> Self {
        let lines: Vec<String> = if Path::new(spec).is_file() {
            std::fs::read_to_string(spec)
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        } else {
            spec.split(',').map(str::to_string).collect()
        };

        let mut simple = HashSet::new();
        let mut complex = Vec::new();
        for raw in lines {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with("# ") {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if lower.contains(char::is_whitespace) {
                let mut ors = Vec::new();
                let mut ands = Vec::new();
                for word in lower.split_whitespace() {
                    if let Some(t) = word.strip_prefix('~') {
                        ors.push(t.to_string());
                    } else if let Some(t) = word.strip_prefix('-') {
                        ands.push(TagRulePart::Forbid(t.to_string()));
                    } else {
                        ands.push(TagRulePart::Require(word.to_string()));
                    }
                }
                if ors.is_empty() {
                    complex.push(ands);
                } else {
                    for o in ors {
                        let mut variant = ands.clone();
                        variant.push(TagRulePart::Require(o));
                        complex.push(variant);
                    }
                }
            } else if let Some(t) = lower.strip_prefix('~') {
                simple.insert(t.to_string());
            } else if let Some(t) = lower.strip_prefix('-') {
                complex.push(vec![TagRulePart::Forbid(t.to_string())]);
            } else {
                simple.insert(lower);
            }
        }
        Self {
            whitelist,
            simple,
            complex,
        }
    }

    pub fn allows(&self, fields: &BTreeMap<String, String>) -> bool {
        let raw_tags = fields
            .get("tags")
            .or_else(|| fields.get("tag_string"))
            .map(String::as_str)
            .unwrap_or("");
        if raw_tags.is_empty() {
            return true;
        }
        let item_tags: HashSet<String> = if raw_tags.contains(", ") {
            raw_tags
                .split(", ")
                .map(|t| t.trim().to_ascii_lowercase())
                .filter(|t| !t.is_empty())
                .collect()
        } else {
            raw_tags
                .split_whitespace()
                .map(|t| t.trim_matches(',').to_ascii_lowercase())
                .filter(|t| !t.is_empty())
                .collect()
        };

        let mut matched = item_tags.iter().any(|t| self.simple.contains(t));
        if !matched {
            matched = self.complex.iter().any(|clause| {
                clause.iter().all(|part| match part {
                    TagRulePart::Require(t) => item_tags.contains(t),
                    TagRulePart::Forbid(t) => !item_tags.contains(t),
                })
            });
        }
        if self.whitelist {
            matched
        } else {
            !matched
        }
    }
}

#[derive(Debug, Clone)]
pub struct CategoryFilter {
    whitelist: bool,
    cats: HashSet<String>,
}

impl CategoryFilter {
    pub fn parse(spec: &str, whitelist: bool) -> Self {
        let cats = spec
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        Self { whitelist, cats }
    }

    pub fn allows(&self, category: &str) -> bool {
        if matches!(category, "oauth" | "recursive" | "noop" | "urlshortener") {
            return true;
        }
        let lower = category.to_ascii_lowercase();
        let hit = self.cats.contains(&lower);
        if self.whitelist {
            hit
        } else {
            !hit
        }
    }
}

#[derive(Debug, Clone)]
pub struct RangeMatcher {
    specs: Vec<RangeSpec>,
    seen: usize,
    pub upper: usize,
}

impl RangeMatcher {
    pub fn parse(spec: &str) -> Result<Self> {
        let specs = parse_range(spec)?;
        let upper = specs
            .iter()
            .map(|r| r.stop.saturating_sub(1))
            .max()
            .unwrap_or(0);
        Ok(Self {
            specs,
            seen: 0,
            upper,
        })
    }

    pub fn next_matches(&mut self) -> RangeDecision {
        if self.seen >= self.upper && !self.specs.is_empty() {
            return RangeDecision::Stop;
        }
        self.seen += 1;
        if self.specs.iter().any(|r| r.contains(self.seen)) {
            RangeDecision::Match
        } else {
            RangeDecision::Skip
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeDecision {
    Match,
    Skip,
    Stop,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_filter_expressions() {
        let fields = BTreeMap::from([
            ("width".into(), "1920".into()),
            ("height".into(), "1080".into()),
            ("extension".into(), "png".into()),
            ("tags".into(), "wolf forest night".into()),
            ("title".into(), "Final artwork".into()),
        ]);
        assert!(eval_expr("width >= 1000 and extension in ('jpg', 'png')", &fields).unwrap());
        assert!(eval_expr("'wolf' in tags and not title =~ 'sketch'", &fields).unwrap());
        assert!(!eval_expr("width < 1200 or extension == 'gif'", &fields).unwrap());
        assert!(eval_expr("len(title) > 5 and missing_key == None", &fields).unwrap());
    }

    #[test]
    fn evaluates_tags_dates_and_ranges() {
        let tf = TagFilter::parse("sketch, comic -colored", false);
        let a = BTreeMap::from([("tags".into(), "wolf sketch".into())]);
        let b = BTreeMap::from([("tags".into(), "wolf comic lineart".into())]);
        let c = BTreeMap::from([("tags".into(), "wolf comic colored".into())]);
        assert!(!tf.allows(&a));
        assert!(!tf.allows(&b));
        assert!(tf.allows(&c));

        let after = parse_date_epoch("2026-12-01T00:00:00Z");
        let before = parse_date_epoch("2026-12-10T00:00:00Z");
        assert_eq!(
            check_date_bounds("2026-12-05T12:00:00Z", after, before),
            DateVerdict::Allow
        );
        assert_eq!(
            check_date_bounds("2026-12-11T00:00:00Z", after, before),
            DateVerdict::Skip
        );
        assert_eq!(
            check_date_bounds("2026-11-30T00:00:00Z", after, before),
            DateVerdict::StopExtraction
        );

        let mut rm = RangeMatcher::parse("2-3").unwrap();
        assert_eq!(rm.next_matches(), RangeDecision::Skip);
        assert_eq!(rm.next_matches(), RangeDecision::Match);
        assert_eq!(rm.next_matches(), RangeDecision::Match);
        assert_eq!(rm.next_matches(), RangeDecision::Stop);
    }
}
