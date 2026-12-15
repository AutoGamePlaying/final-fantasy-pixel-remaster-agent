//! The strategy expression language (battle strategy plan §6): a small functional grammar parsed
//! by hand, never `eval()`. Conditions and targets share it, for example:
//!
//! ```text
//! ally.any(hp_pct < 50)
//! not enemy(9001).alive and item(4) > 0
//! ally.first(not alive)
//! enemy.lowest(hp)
//! ```
//!
//! Collection semantics: `any`, `all`, `count`, and `first` iterate every unit of that side
//! (fallen included) so `ally.count(not alive)` and `ally.first(not alive)` work. `lowest` and
//! `highest` only inspect living units (`hp > 0`), because a fallen unit has 0 HP and would always
//! win. `ally.alive` and `enemy.alive` count living units. `ally(name)` and `enemy(name)` return
//! the unit even when fallen; reading a property of a missing unit yields `0`, `alive = false`,
//! and `name = ""`.
//!
//! Corresponds to `src/skills/battle/rules/expr.ts` (`docs/migration-plan.md` §6 M5).

use ffpr_data::shared::format_js_number;
use serde::{Deserialize, Serialize};

use super::catalog::default_catalog;
use super::elements::{ELEMENT_NAMES, to_element};
use super::types::{BattleEvent, BattleSnapshot, Side, SnapshotUnit, StrategyError};

/// A parse error in an expression; carries the 1-based Unicode character position.
///
/// Converts into [`StrategyError`] so runtime callers catching strategy failures handle parse
/// errors uniformly.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ExpressionError {
    pub message: String,
    /// 1-based character position in the expression.
    pub position: usize,
}

impl ExpressionError {
    pub fn new(message: impl Into<String>, position: usize) -> Self {
        Self {
            message: message.into(),
            position,
        }
    }
}

impl From<ExpressionError> for StrategyError {
    fn from(error: ExpressionError) -> Self {
        StrategyError::with_position(error.message, error.position)
    }
}

/// Comparison operator in an expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CompareOp {
    #[serde(rename = "<")]
    Lt,
    #[serde(rename = "<=")]
    Le,
    #[serde(rename = "==")]
    Eq,
    #[serde(rename = "!=")]
    Ne,
    #[serde(rename = ">=")]
    Ge,
    #[serde(rename = ">")]
    Gt,
}

impl CompareOp {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Ge => ">=",
            Self::Gt => ">",
        }
    }
}

/// Static value kind tracked by the expression parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueKind {
    Number,
    String,
    Boolean,
    Unit,
    Set,
    All,
    Battle,
}

/// Numeric unit attributes accepted by `lowest(...)` and `highest(...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NumericAttribute {
    Hp,
    MaxHp,
    HpPct,
    Mp,
    MaxMp,
    MpPct,
    Id,
}

const NUMERIC_ATTRIBUTE_NAMES: [&str; 7] =
    ["hp", "max_hp", "hp_pct", "mp", "max_mp", "mp_pct", "id"];

impl NumericAttribute {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "hp" => Some(Self::Hp),
            "max_hp" => Some(Self::MaxHp),
            "hp_pct" => Some(Self::HpPct),
            "mp" => Some(Self::Mp),
            "max_mp" => Some(Self::MaxMp),
            "mp_pct" => Some(Self::MpPct),
            "id" => Some(Self::Id),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hp => "hp",
            Self::MaxHp => "max_hp",
            Self::HpPct => "hp_pct",
            Self::Mp => "mp",
            Self::MaxMp => "max_mp",
            Self::MpPct => "mp_pct",
            Self::Id => "id",
        }
    }
}

/// Selector inside `ally(...)` or `enemy(...)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitSelector {
    Name(String),
    Id(i64),
}

/// Starting node of a [`PathExpression`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathHead {
    SelfUnit,
    Side(Side),
    Unit {
        side: Side,
        selector: UnitSelector,
    },
    Item {
        name: String,
    },
    Turn,
    Battle,
    /// A bare unit property/method inside `any`/`all`/`count`/`first`.
    Predicate,
}

/// Ranking method on a side set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RankKind {
    Lowest,
    Highest,
}

impl RankKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lowest => "lowest",
            Self::Highest => "highest",
        }
    }
}

/// Predicate-taking method on a side set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PredicateKind {
    Any,
    All,
    Count,
    First,
}

impl PredicateKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::All => "all",
            Self::Count => "count",
            Self::First => "first",
        }
    }
}

/// Single-argument boolean query method on a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnitMethodKind {
    Has,
    Weak,
    Absorbs,
    Immune,
}

impl UnitMethodKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Has => "has",
            Self::Weak => "weak",
            Self::Absorbs => "absorbs",
            Self::Immune => "immune",
        }
    }
}

/// One `.property` or `.method(...)` step on a [`PathExpression`].
#[derive(Debug, Clone, PartialEq)]
pub enum PathMember {
    Property {
        name: String,
    },
    Rank {
        name: RankKind,
        attribute: NumericAttribute,
    },
    Predicate {
        name: PredicateKind,
        predicate: Box<Expression>,
    },
    UnitMethod {
        name: UnitMethodKind,
        argument: String,
    },
    Used {
        argument: String,
        window: Option<f64>,
    },
}

/// A path expression starting from a head and chaining zero or more members.
#[derive(Debug, Clone, PartialEq)]
pub struct PathExpression {
    pub value_type: ValueKind,
    pub head: PathHead,
    pub members: Vec<PathMember>,
}

/// Parsed expression AST.
#[derive(Debug, Clone, PartialEq)]
pub enum Expression {
    Path(PathExpression),
    Number(f64),
    String(String),
    Boolean(bool),
    Not(Box<Expression>),
    And {
        left: Box<Expression>,
        right: Box<Expression>,
    },
    Or {
        left: Box<Expression>,
        right: Box<Expression>,
    },
    Compare {
        op: CompareOp,
        left: Box<Expression>,
        right: Box<Expression>,
    },
}

/// Returns the static [`ValueKind`] of a parsed [`Expression`].
pub fn expression_type(expression: &Expression) -> ValueKind {
    match expression {
        Expression::Path(path) => path.value_type,
        Expression::Not(_)
        | Expression::And { .. }
        | Expression::Or { .. }
        | Expression::Compare { .. }
        | Expression::Boolean(_) => ValueKind::Boolean,
        Expression::Number(_) => ValueKind::Number,
        Expression::String(_) => ValueKind::String,
    }
}

// ---------------------------------------------------------------------------------------------
// Tokens and parsing

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Punct {
    Dot,
    LParen,
    RParen,
    Comma,
}

impl Punct {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Dot => ".",
            Self::LParen => "(",
            Self::RParen => ")",
            Self::Comma => ",",
        }
    }
}

#[derive(Debug, Clone)]
enum TokenKind {
    Word(String),
    Number(f64),
    String(String),
    Punct(Punct),
    Op(CompareOp),
    Eof,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    /// Byte offset into `source`.
    offset: usize,
}

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

fn is_word_start(ch: char) -> bool {
    ch.is_alphabetic() || ch == '_'
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphabetic() || ch.is_numeric() || ch == '_'
}

fn char_position(source: &str, byte_offset: usize) -> usize {
    let end = byte_offset.min(source.len());
    source[..end].chars().count() + 1
}

fn token_text(token: &Token) -> String {
    match &token.kind {
        TokenKind::Word(value) | TokenKind::String(value) => value.clone(),
        TokenKind::Number(value) => format_js_number(*value),
        TokenKind::Op(op) => op.as_str().to_owned(),
        TokenKind::Punct(punct) => punct.as_str().to_owned(),
        TokenKind::Eof => "结尾".to_owned(),
    }
}

/// Matches `/^-?\d+(?:\.\d+)?/u` at the start of `input`, returning the matched byte length.
fn scan_number_prefix(input: &str) -> Option<&str> {
    let bytes = input.as_bytes();
    let mut index = 0;
    if bytes.get(index) == Some(&b'-') {
        index += 1;
    }
    let digits_start = index;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    if index == digits_start {
        return None;
    }
    if bytes.get(index) == Some(&b'.') && bytes.get(index + 1).is_some_and(u8::is_ascii_digit) {
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
    }
    Some(&input[..index])
}

fn tokenize(source: &str) -> Result<Vec<Token>, ExpressionError> {
    let mut tokens = Vec::new();
    let mut index = 0;

    let fail = |offset: usize, message: String| -> ExpressionError {
        ExpressionError::new(message, char_position(source, offset))
    };

    while index < source.len() {
        let rest = &source[index..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if is_js_whitespace(ch) {
            index += ch.len_utf8();
            continue;
        }
        match ch {
            '.' => {
                tokens.push(Token {
                    kind: TokenKind::Punct(Punct::Dot),
                    offset: index,
                });
                index += 1;
                continue;
            }
            '(' => {
                tokens.push(Token {
                    kind: TokenKind::Punct(Punct::LParen),
                    offset: index,
                });
                index += 1;
                continue;
            }
            ')' => {
                tokens.push(Token {
                    kind: TokenKind::Punct(Punct::RParen),
                    offset: index,
                });
                index += 1;
                continue;
            }
            ',' => {
                tokens.push(Token {
                    kind: TokenKind::Punct(Punct::Comma),
                    offset: index,
                });
                index += 1;
                continue;
            }
            '<' | '>' | '=' | '!' => {
                if let Some(two_op) = rest.get(..2).and_then(|two| match two {
                    "<=" => Some(CompareOp::Le),
                    ">=" => Some(CompareOp::Ge),
                    "==" => Some(CompareOp::Eq),
                    "!=" => Some(CompareOp::Ne),
                    _ => None,
                }) {
                    tokens.push(Token {
                        kind: TokenKind::Op(two_op),
                        offset: index,
                    });
                    index += 2;
                    continue;
                }
                if ch == '<' {
                    tokens.push(Token {
                        kind: TokenKind::Op(CompareOp::Lt),
                        offset: index,
                    });
                    index += 1;
                    continue;
                }
                if ch == '>' {
                    tokens.push(Token {
                        kind: TokenKind::Op(CompareOp::Gt),
                        offset: index,
                    });
                    index += 1;
                    continue;
                }
                return Err(fail(
                    index,
                    format!("不认识的符号「{ch}」;比较符是 < <= == != >= >"),
                ));
            }
            '"' | '\'' => {
                let quote = ch;
                let start = index;
                index += 1;
                let mut value = String::new();
                let mut closed = false;
                while index < source.len() {
                    let Some(current) = source[index..].chars().next() else {
                        break;
                    };
                    index += current.len_utf8();
                    if current == quote {
                        closed = true;
                        break;
                    }
                    if current == '\\' {
                        let Some(escaped) = source[index..].chars().next() else {
                            break;
                        };
                        index += escaped.len_utf8();
                        let mapped = match escaped {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            other => other,
                        };
                        value.push(mapped);
                        continue;
                    }
                    value.push(current);
                }
                if !closed {
                    return Err(fail(start, "字符串没有结束".to_owned()));
                }
                tokens.push(Token {
                    kind: TokenKind::String(value),
                    offset: start,
                });
                continue;
            }
            _ => {}
        }

        if ch == '-' || ch.is_ascii_digit() {
            let Some(raw) = scan_number_prefix(rest) else {
                return Err(fail(index, format!("不认识的符号「{ch}」")));
            };
            let number = raw
                .parse::<f64>()
                .map_err(|_| fail(index, format!("不认识的符号「{ch}」")))?;
            tokens.push(Token {
                kind: TokenKind::Number(number),
                offset: index,
            });
            index += raw.len();
            continue;
        }

        if is_word_start(ch) {
            let start = index;
            while index < source.len() {
                let Some(current) = source[index..].chars().next() else {
                    break;
                };
                if !is_word_char(current) {
                    break;
                }
                index += current.len_utf8();
            }
            tokens.push(Token {
                kind: TokenKind::Word(source[start..index].to_owned()),
                offset: start,
            });
            continue;
        }

        return Err(fail(index, format!("不认识的符号「{ch}」")));
    }

    tokens.push(Token {
        kind: TokenKind::Eof,
        offset: source.len(),
    });
    Ok(tokens)
}

struct MemberResult {
    member: PathMember,
    value_type: ValueKind,
}

struct Parser<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    index: usize,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Result<Self, ExpressionError> {
        let tokens = tokenize(source)?;
        Ok(Self {
            source,
            tokens,
            index: 0,
        })
    }

    fn parse(&mut self) -> Result<Expression, ExpressionError> {
        let expression = self.parse_or(false)?;
        let extra = self.peek().clone();
        if !matches!(extra.kind, TokenKind::Eof) {
            return Err(self.error(extra.offset, format!("多了「{}」", token_text(&extra))));
        }
        Ok(expression)
    }

    fn peek(&self) -> &Token {
        static EOF_FALLBACK: Token = Token {
            kind: TokenKind::Eof,
            offset: 0,
        };
        self.tokens
            .get(self.index)
            .or_else(|| self.tokens.last())
            .unwrap_or(&EOF_FALLBACK)
    }

    fn error(&self, offset: usize, message: impl Into<String>) -> ExpressionError {
        ExpressionError::new(message, char_position(self.source, offset))
    }

    fn match_punct(&mut self, value: Punct) -> bool {
        if matches!(self.peek().kind, TokenKind::Punct(p) if p == value) {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn expect_punct(&mut self, value: Punct) -> Result<Token, ExpressionError> {
        let token = self.peek().clone();
        if matches!(token.kind, TokenKind::Punct(p) if p == value) {
            self.index += 1;
            Ok(token)
        } else {
            Err(self.error(token.offset, format!("这里要写「{}」", value.as_str())))
        }
    }

    fn match_word(&mut self, value: &str) -> bool {
        if matches!(&self.peek().kind, TokenKind::Word(w) if w == value) {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn expect_word(&mut self, message: &str) -> Result<(String, usize), ExpressionError> {
        let token = self.peek().clone();
        if let TokenKind::Word(word) = token.kind {
            self.index += 1;
            Ok((word, token.offset))
        } else {
            Err(self.error(token.offset, message))
        }
    }

    fn parse_or(&mut self, in_predicate: bool) -> Result<Expression, ExpressionError> {
        let mut left = self.parse_and(in_predicate)?;
        while self.match_word("or") {
            let right = self.parse_and(in_predicate)?;
            left = Expression::Or {
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self, in_predicate: bool) -> Result<Expression, ExpressionError> {
        let mut left = self.parse_not(in_predicate)?;
        while self.match_word("and") {
            let right = self.parse_not(in_predicate)?;
            left = Expression::And {
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_not(&mut self, in_predicate: bool) -> Result<Expression, ExpressionError> {
        if self.match_word("not") {
            let operand = self.parse_not(in_predicate)?;
            return Ok(Expression::Not(Box::new(operand)));
        }
        self.parse_compare(in_predicate)
    }

    fn parse_compare(&mut self, in_predicate: bool) -> Result<Expression, ExpressionError> {
        let left_start = self.peek().offset;
        let left = self.parse_value(in_predicate)?;
        let token = self.peek().clone();
        if let TokenKind::Op(op) = token.kind {
            self.index += 1;
            let right_start = self.peek().offset;
            let right = self.parse_value(in_predicate)?;
            if op != CompareOp::Eq && op != CompareOp::Ne {
                self.ensure_ordered_numeric(&left, op, left_start, token.offset)?;
                let right_end = self.peek().offset;
                self.ensure_ordered_numeric(&right, op, right_start, right_end)?;
            }
            return Ok(Expression::Compare {
                op,
                left: Box::new(left),
                right: Box::new(right),
            });
        }
        Ok(left)
    }

    /// Task 53: `ally.lowest(hp_pct) < 30` compares a unit with a number. The parser knows the
    /// type, so reject it here with the expression to write instead; the executor never sees it.
    fn ensure_ordered_numeric(
        &self,
        expression: &Expression,
        op: CompareOp,
        start: usize,
        end: usize,
    ) -> Result<(), ExpressionError> {
        let value_type = expression_type(expression);
        if !matches!(
            value_type,
            ValueKind::Unit | ValueKind::Set | ValueKind::All | ValueKind::Battle
        ) {
            return Ok(());
        }
        let end = end.max(start).min(self.source.len());
        let start_clamped = start.min(end);
        let text = self.source[start_clamped..end].trim();
        Err(self.error(start, ordered_comparison_message(value_type, text, op)))
    }

    fn parse_value(&mut self, in_predicate: bool) -> Result<Expression, ExpressionError> {
        let token = self.peek().clone();
        match token.kind {
            TokenKind::Number(value) => {
                self.index += 1;
                Ok(Expression::Number(value))
            }
            TokenKind::String(value) => {
                self.index += 1;
                Ok(Expression::String(value))
            }
            TokenKind::Punct(Punct::LParen) => {
                self.index += 1;
                let expression = self.parse_or(in_predicate)?;
                self.expect_punct(Punct::RParen)?;
                Ok(expression)
            }
            TokenKind::Word(word) => {
                self.index += 1;
                if word == "true" {
                    return Ok(Expression::Boolean(true));
                }
                if word == "false" {
                    return Ok(Expression::Boolean(false));
                }
                if is_head_word(&word) {
                    return self.parse_head(&word, token.offset).map(Expression::Path);
                }
                if in_predicate {
                    return self
                        .parse_bare_unit(&word, token.offset)
                        .map(Expression::Path);
                }
                Err(self.error(
                    token.offset,
                    format!("不认识的开头 {word};能用:self、ally、enemy、item(...)、turn、battle"),
                ))
            }
            _ => Err(self.error(token.offset, "这里要写一个值")),
        }
    }

    fn parse_head(&mut self, word: &str, offset: usize) -> Result<PathExpression, ExpressionError> {
        match word {
            "self" => {
                self.parse_members(PathHead::SelfUnit, ValueKind::Unit, Some(Side::Ally), word)
            }
            "ally" | "enemy" => {
                let side = if word == "ally" {
                    Side::Ally
                } else {
                    Side::Enemy
                };
                if self.peek_is_punct(Punct::LParen) {
                    let selector = self.parse_selector(side)?;
                    return self.parse_members(
                        PathHead::Unit { side, selector },
                        ValueKind::Unit,
                        Some(side),
                        word,
                    );
                }
                self.parse_members(PathHead::Side(side), ValueKind::Set, Some(side), word)
            }
            "item" => self.parse_item(),
            "turn" => self.parse_members(PathHead::Turn, ValueKind::Number, None, word),
            "battle" => self.parse_members(PathHead::Battle, ValueKind::Battle, None, word),
            _ => Err(self.error(offset, format!("不认识的开头 {word}"))),
        }
    }

    fn parse_item(&mut self) -> Result<PathExpression, ExpressionError> {
        self.expect_punct(Punct::LParen)?;
        let argument = self.peek().clone();
        let raw_name = match argument.kind {
            TokenKind::Word(ref value) | TokenKind::String(ref value) => value.clone(),
            TokenKind::Number(value) => format_js_number(value),
            _ => {
                return Err(self.error(
                    argument.offset,
                    "item(...) 里要写道具名或编号,比如 item(不死鸟之尾) 或 item(4)",
                ));
            }
        };
        if raw_name.trim().is_empty() {
            return Err(self.error(argument.offset, "item(...) 里的道具名不能是空的"));
        }
        self.index += 1;
        self.expect_punct(Punct::RParen)?;
        let peeked = self.peek();
        if matches!(peeked.kind, TokenKind::Punct(Punct::Dot)) {
            return Err(self.error(peeked.offset, "item(...) 后面不能再写属性"));
        }
        Ok(PathExpression {
            value_type: ValueKind::Number,
            head: PathHead::Item { name: raw_name },
            members: Vec::new(),
        })
    }

    fn parse_selector(&mut self, side: Side) -> Result<UnitSelector, ExpressionError> {
        self.expect_punct(Punct::LParen)?;
        let argument = self.peek().clone();
        match argument.kind {
            TokenKind::Word(value) | TokenKind::String(value) => {
                if value.trim().is_empty() {
                    return Err(self.error(argument.offset, "名字不能是空的"));
                }
                self.index += 1;
                self.expect_punct(Punct::RParen)?;
                Ok(UnitSelector::Name(value))
            }
            TokenKind::Number(value) => {
                self.index += 1;
                if !value.is_finite()
                    || value.fract() != 0.0
                    || value < 0.0
                    || value > 9_007_199_254_740_991.0
                {
                    return Err(self.error(argument.offset, "编号要写成非负整数,比如 enemy(282)"));
                }
                self.expect_punct(Punct::RParen)?;
                Ok(UnitSelector::Id(value as i64))
            }
            _ => Err(self.error(
                argument.offset,
                format!("{}(...) 里要写名字或编号,比如 enemy(282)", side.as_str()),
            )),
        }
    }

    fn parse_bare_unit(
        &mut self,
        word: &str,
        offset: usize,
    ) -> Result<PathExpression, ExpressionError> {
        let first = self.parse_unit_member(word, offset)?;
        let mut members = vec![first.member];
        let mut current = first.value_type;
        while self.match_punct(Punct::Dot) {
            let (member_word, member_offset) = self.expect_word("点号后面要写属性或方法")?;
            let parsed = self.parse_member(&member_word, member_offset, current, None)?;
            members.push(parsed.member);
            current = parsed.value_type;
        }
        Ok(PathExpression {
            value_type: current,
            head: PathHead::Predicate,
            members,
        })
    }

    fn parse_members(
        &mut self,
        head: PathHead,
        initial_type: ValueKind,
        side: Option<Side>,
        head_text: &str,
    ) -> Result<PathExpression, ExpressionError> {
        let mut members = Vec::new();
        let mut current = initial_type;
        if !matches!(
            current,
            ValueKind::Set | ValueKind::Unit | ValueKind::Battle
        ) {
            let token = self.peek();
            if matches!(token.kind, TokenKind::Punct(Punct::Dot)) {
                return Err(self.error(token.offset, format!("{head_text} 后面不能再写属性")));
            }
            return Ok(PathExpression {
                value_type: current,
                head,
                members,
            });
        }
        while self.match_punct(Punct::Dot) {
            let (member_word, member_offset) = self.expect_word("点号后面要写属性或方法")?;
            let parsed = self.parse_member(&member_word, member_offset, current, side)?;
            members.push(parsed.member);
            current = parsed.value_type;
            if !matches!(
                current,
                ValueKind::Set | ValueKind::Unit | ValueKind::Battle
            ) {
                let token = self.peek();
                if matches!(token.kind, TokenKind::Punct(Punct::Dot)) {
                    return Err(self.error(token.offset, format!("{member_word} 后面不能再写属性")));
                }
                break;
            }
        }
        Ok(PathExpression {
            value_type: current,
            head,
            members,
        })
    }

    fn parse_member(
        &mut self,
        name: &str,
        offset: usize,
        value_type: ValueKind,
        side: Option<Side>,
    ) -> Result<MemberResult, ExpressionError> {
        match value_type {
            ValueKind::Set => self.parse_set_member(name, offset, side.unwrap_or(Side::Ally)),
            ValueKind::Unit => self.parse_unit_member(name, offset),
            ValueKind::Battle => self.parse_battle_member(name, offset),
            other => Err(self.error(offset, format!("{} 后面不能再写属性", type_label(other)))),
        }
    }

    fn parse_set_member(
        &mut self,
        name: &str,
        offset: usize,
        side: Side,
    ) -> Result<MemberResult, ExpressionError> {
        match name {
            "alive" => {
                self.ensure_no_arguments(name, offset)?;
                Ok(MemberResult {
                    member: PathMember::Property {
                        name: name.to_owned(),
                    },
                    value_type: ValueKind::Number,
                })
            }
            "boss" => {
                if side != Side::Enemy {
                    return Err(self.error(offset, "只有敌人集合有首领"));
                }
                self.ensure_no_arguments(name, offset)?;
                Ok(MemberResult {
                    member: PathMember::Property {
                        name: name.to_owned(),
                    },
                    value_type: ValueKind::Unit,
                })
            }
            "all" => {
                if !self.peek_is_punct(Punct::LParen) {
                    return Ok(MemberResult {
                        member: PathMember::Property {
                            name: name.to_owned(),
                        },
                        value_type: ValueKind::All,
                    });
                }
                let predicate = self.parse_predicate()?;
                Ok(MemberResult {
                    member: PathMember::Predicate {
                        name: PredicateKind::All,
                        predicate: Box::new(predicate),
                    },
                    value_type: ValueKind::Boolean,
                })
            }
            "any" | "count" | "first" => {
                if !self.peek_is_punct(Punct::LParen) {
                    return Err(self.error(
                        offset,
                        format!("{name} 要写成 {name}(谓词),比如 {name}(hp_pct < 50)"),
                    ));
                }
                let (kind, value_type) = match name {
                    "count" => (PredicateKind::Count, ValueKind::Number),
                    "first" => (PredicateKind::First, ValueKind::Unit),
                    _ => (PredicateKind::Any, ValueKind::Boolean),
                };
                let predicate = self.parse_predicate()?;
                Ok(MemberResult {
                    member: PathMember::Predicate {
                        name: kind,
                        predicate: Box::new(predicate),
                    },
                    value_type,
                })
            }
            "lowest" | "highest" => {
                self.expect_punct(Punct::LParen)?;
                let (attr_word, attr_offset) =
                    self.expect_word(&format!("{name}(...) 里要写数值属性,比如 {name}(hp_pct)"))?;
                let Some(attribute) = NumericAttribute::parse(&attr_word) else {
                    return Err(self.error(
                        attr_offset,
                        format!(
                            "不认识的属性 {attr_word};能用:{}",
                            NUMERIC_ATTRIBUTE_NAMES.join("、")
                        ),
                    ));
                };
                self.expect_punct(Punct::RParen)?;
                let kind = if name == "lowest" {
                    RankKind::Lowest
                } else {
                    RankKind::Highest
                };
                Ok(MemberResult {
                    member: PathMember::Rank {
                        name: kind,
                        attribute,
                    },
                    value_type: ValueKind::Unit,
                })
            }
            _ => Err(self.error(offset, unknown_method_message(name, &SET_MEMBERS))),
        }
    }

    fn parse_unit_member(
        &mut self,
        name: &str,
        offset: usize,
    ) -> Result<MemberResult, ExpressionError> {
        let unit_method = match name {
            "has" => Some(UnitMethodKind::Has),
            "weak" => Some(UnitMethodKind::Weak),
            "absorbs" => Some(UnitMethodKind::Absorbs),
            "immune" => Some(UnitMethodKind::Immune),
            _ => None,
        };
        if let Some(method) = unit_method {
            let raw = self.parse_word_argument(name)?;
            let argument = if method == UnitMethodKind::Has {
                raw
            } else {
                let Some(element) = to_element(&raw) else {
                    return Err(self.error(
                        offset,
                        format!("属性「{raw}」不认识;能用:{}", ELEMENT_NAMES.join("、")),
                    ));
                };
                element.as_str().to_owned()
            };
            return Ok(MemberResult {
                member: PathMember::UnitMethod {
                    name: method,
                    argument,
                },
                value_type: ValueKind::Boolean,
            });
        }
        if name == "used" {
            let member = self.parse_used()?;
            return Ok(MemberResult {
                member,
                value_type: ValueKind::Boolean,
            });
        }
        if name == "countered" {
            self.ensure_no_arguments(name, offset)?;
            return Ok(MemberResult {
                member: PathMember::Property {
                    name: name.to_owned(),
                },
                value_type: ValueKind::Boolean,
            });
        }
        if let Some(property_type) = unit_property_kind(name) {
            self.ensure_no_arguments(name, offset)?;
            return Ok(MemberResult {
                member: PathMember::Property {
                    name: name.to_owned(),
                },
                value_type: property_type,
            });
        }
        Err(self.error(offset, unknown_method_message(name, &UNIT_CANDIDATES)))
    }

    fn parse_battle_member(
        &mut self,
        name: &str,
        offset: usize,
    ) -> Result<MemberResult, ExpressionError> {
        if name == "seconds" {
            self.ensure_no_arguments(name, offset)?;
            return Ok(MemberResult {
                member: PathMember::Property {
                    name: name.to_owned(),
                },
                value_type: ValueKind::Number,
            });
        }
        if name == "boss" {
            self.ensure_no_arguments(name, offset)?;
            return Ok(MemberResult {
                member: PathMember::Property {
                    name: name.to_owned(),
                },
                value_type: ValueKind::Boolean,
            });
        }
        Err(self.error(offset, unknown_method_message(name, &["seconds", "boss"])))
    }

    fn parse_predicate(&mut self) -> Result<Expression, ExpressionError> {
        self.expect_punct(Punct::LParen)?;
        let predicate = self.parse_or(true)?;
        self.expect_punct(Punct::RParen)?;
        Ok(predicate)
    }

    fn parse_word_argument(&mut self, name: &str) -> Result<String, ExpressionError> {
        self.expect_punct(Punct::LParen)?;
        let argument = self.peek().clone();
        let value = match argument.kind {
            TokenKind::Word(value) | TokenKind::String(value) => value,
            _ => return Err(self.error(argument.offset, format!("{name}(...) 里要写一个名字"))),
        };
        if value.trim().is_empty() {
            return Err(self.error(argument.offset, format!("{name}(...) 里的名字不能是空的")));
        }
        self.index += 1;
        self.expect_punct(Punct::RParen)?;
        Ok(value)
    }

    fn parse_used(&mut self) -> Result<PathMember, ExpressionError> {
        self.expect_punct(Punct::LParen)?;
        let argument = self.peek().clone();
        let ability = match argument.kind {
            TokenKind::Word(value) | TokenKind::String(value) => value,
            _ => {
                return Err(self.error(argument.offset, "used(...) 里要写能力名或 any_magic"));
            }
        };
        if ability.trim().is_empty() {
            return Err(self.error(argument.offset, "used(...) 里的能力名不能是空的"));
        }
        self.index += 1;
        if self.match_punct(Punct::Comma) {
            let window = self.peek().clone();
            let TokenKind::Number(seconds) = window.kind else {
                return Err(self.error(
                    window.offset,
                    "used(...) 的第二个参数要是秒数,比如 used(治疗, 30)",
                ));
            };
            if seconds < 0.0 {
                return Err(self.error(
                    window.offset,
                    "used(...) 的第二个参数要是秒数,比如 used(治疗, 30)",
                ));
            }
            self.index += 1;
            self.expect_punct(Punct::RParen)?;
            return Ok(PathMember::Used {
                argument: ability,
                window: Some(seconds),
            });
        }
        self.expect_punct(Punct::RParen)?;
        Ok(PathMember::Used {
            argument: ability,
            window: None,
        })
    }

    fn ensure_no_arguments(&self, name: &str, offset: usize) -> Result<(), ExpressionError> {
        if self.peek_is_punct(Punct::LParen) {
            return Err(self.error(offset, format!("{name} 不带参数")));
        }
        Ok(())
    }

    fn peek_is_punct(&self, value: Punct) -> bool {
        matches!(self.peek().kind, TokenKind::Punct(p) if p == value)
    }
}

const SET_MEMBERS: [&str; 8] = [
    "any", "all", "count", "first", "lowest", "highest", "alive", "boss",
];

const UNIT_CANDIDATES: [&str; 15] = [
    "hp",
    "max_hp",
    "hp_pct",
    "mp",
    "max_mp",
    "mp_pct",
    "id",
    "name",
    "alive",
    "has",
    "weak",
    "absorbs",
    "immune",
    "used",
    "countered",
];

fn unit_property_kind(name: &str) -> Option<ValueKind> {
    match name {
        "hp" | "max_hp" | "hp_pct" | "mp" | "max_mp" | "mp_pct" | "id" => Some(ValueKind::Number),
        "name" => Some(ValueKind::String),
        "alive" => Some(ValueKind::Boolean),
        _ => None,
    }
}

fn type_label(value_type: ValueKind) -> &'static str {
    match value_type {
        ValueKind::Number => "数字",
        ValueKind::String => "字符串",
        ValueKind::Boolean => "真假值",
        ValueKind::Unit => "单位",
        ValueKind::Set => "集合",
        ValueKind::All => "全体",
        ValueKind::Battle => "战斗",
    }
}

fn ordered_comparison_message(value_type: ValueKind, text: &str, op: CompareOp) -> String {
    let op_str = op.as_str();
    match value_type {
        ValueKind::Unit => {
            let side = if text.starts_with("enemy") {
                "enemy"
            } else {
                "ally"
            };
            let who = if side == "enemy" {
                "一个敌人"
            } else {
                "一个人"
            };
            format!(
                "「{text}」是{who},不是数;要比它的 HP 比例写「{text}.hp_pct < 30」,或者写「{side}.any(hp_pct < 30)」"
            )
        }
        ValueKind::Set => format!(
            "「{text}」是一个集合,不是数;要数人数写「{text}.alive」,比如「{text}.alive {op_str} 3」"
        ),
        ValueKind::All => format!(
            "「{text}」是「全体」,不是数;要数人数写「ally.alive」,比如「ally.alive {op_str} 3」"
        ),
        ValueKind::Battle => format!(
            "「{text}」是战斗,不是数;要读秒数写「battle.seconds」,比如「battle.seconds {op_str} 30」"
        ),
        _ => format!("「{text}」不是数,不能写在 {op_str} 两边"),
    }
}

fn is_head_word(value: &str) -> bool {
    matches!(
        value,
        "self" | "ally" | "enemy" | "item" | "turn" | "battle"
    )
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a_units: Vec<u16> = a.encode_utf16().collect();
    let b_units: Vec<u16> = b.encode_utf16().collect();
    let mut rows: Vec<usize> = (0..=b_units.len()).collect();
    for (i, &a_ch) in a_units.iter().enumerate() {
        let mut previous = rows[0];
        rows[0] = i + 1;
        for (j, &b_ch) in b_units.iter().enumerate() {
            let current = rows[j + 1];
            let cost = usize::from(a_ch != b_ch);
            rows[j + 1] = (rows[j + 1] + 1).min(rows[j] + 1).min(previous + cost);
            previous = current;
        }
    }
    rows[b_units.len()]
}

fn unknown_method_message(name: &str, candidates: &[&str]) -> String {
    let mut best: Option<&str> = None;
    let mut best_distance = usize::MAX;
    for &candidate in candidates {
        let distance = edit_distance(name, candidate);
        if distance < best_distance {
            best = Some(candidate);
            best_distance = distance;
        }
    }
    if let Some(suggested) = best
        && best_distance <= 2
        && name.encode_utf16().count() >= 3
    {
        return format!("不认识的方法 {name},是不是 {suggested}?");
    }
    format!("不认识的方法 {name};能用:{}", candidates.join("、"))
}

/// Parses one expression. Returns [`ExpressionError`] with a 1-based character position on failure.
pub fn parse_expression(source: &str) -> Result<Expression, ExpressionError> {
    Parser::new(source)?.parse()
}

// ---------------------------------------------------------------------------------------------
// Evaluation

/// Result of evaluating an expression against a [`BattleSnapshot`].
#[derive(Debug, Clone, PartialEq)]
pub enum Evaluation {
    Number(f64),
    String(String),
    Boolean(bool),
    Unit {
        side: Side,
        unit: Option<Box<SnapshotUnit>>,
    },
    Set {
        side: Side,
    },
    All {
        side: Side,
    },
    Battle(Box<BattleSnapshot>),
}

impl Evaluation {
    /// JavaScript-aligned truthiness for expression conditions (`0`/`NaN`, `""`, `false`, and a
    /// missing unit are false; sets, `all`, and `battle` are true).
    pub fn truthiness(&self) -> bool {
        match self {
            Self::Number(value) => *value != 0.0 && !value.is_nan(),
            Self::String(value) => !value.is_empty(),
            Self::Boolean(value) => *value,
            Self::Unit { unit, .. } => unit.is_some(),
            Self::Set { .. } | Self::All { .. } | Self::Battle(_) => true,
        }
    }
}

/// Resolved rule target returned by [`resolve_target`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Target {
    Unit { side: Side, unit: Box<SnapshotUnit> },
    All { side: Side },
}

/// Internal evaluation value borrowing from `BattleSnapshot` to avoid cloning units and snapshots
/// on every path step.
enum EvalValue<'a> {
    Number(f64),
    String(String),
    Boolean(bool),
    Unit {
        side: Side,
        unit: Option<&'a SnapshotUnit>,
    },
    Set {
        side: Side,
    },
    All {
        side: Side,
    },
    Battle,
}

impl<'a> EvalValue<'a> {
    fn into_owned(self, snapshot: &BattleSnapshot) -> Evaluation {
        match self {
            Self::Number(v) => Evaluation::Number(v),
            Self::String(v) => Evaluation::String(v),
            Self::Boolean(v) => Evaluation::Boolean(v),
            Self::Unit { side, unit } => Evaluation::Unit {
                side,
                unit: unit.cloned().map(Box::new),
            },
            Self::Set { side } => Evaluation::Set { side },
            Self::All { side } => Evaluation::All { side },
            Self::Battle => Evaluation::Battle(Box::new(snapshot.clone())),
        }
    }

    fn truthiness(&self) -> bool {
        match self {
            Self::Number(value) => *value != 0.0 && !value.is_nan(),
            Self::String(value) => !value.is_empty(),
            Self::Boolean(value) => *value,
            Self::Unit { unit, .. } => unit.is_some(),
            Self::Set { .. } | Self::All { .. } | Self::Battle => true,
        }
    }
}

struct EvalContext<'a> {
    predicate: Option<(Side, &'a SnapshotUnit)>,
}

fn units_of(snapshot: &BattleSnapshot, side: Side) -> &[SnapshotUnit] {
    match side {
        Side::Ally => &snapshot.allies,
        Side::Enemy => &snapshot.enemies,
    }
}

fn find_unit<'a>(
    snapshot: &'a BattleSnapshot,
    side: Side,
    selector: &UnitSelector,
) -> Option<&'a SnapshotUnit> {
    let units = units_of(snapshot, side);
    match selector {
        UnitSelector::Id(id) => units.iter().find(|unit| unit.id == Some(*id)),
        UnitSelector::Name(name) => units.iter().find(|unit| unit.name == *name),
    }
}

fn self_unit(snapshot: &BattleSnapshot) -> EvalValue<'_> {
    let unit = snapshot
        .actor
        .as_deref()
        .and_then(|actor| snapshot.allies.iter().find(|u| u.name == actor));
    EvalValue::Unit {
        side: Side::Ally,
        unit,
    }
}

fn item_count(snapshot: &BattleSnapshot, name: &str) -> f64 {
    let Some(items) = snapshot.items.as_ref() else {
        return 0.0;
    };
    let catalog = snapshot
        .catalog
        .as_ref()
        .unwrap_or_else(|| default_catalog());
    let wanted = if !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()) {
        name.parse::<i64>().ok()
    } else {
        catalog.item_by_name(name).map(|item| item.id)
    };
    let Some(wanted_id) = wanted else {
        return 0.0;
    };
    let mut total = 0_i64;
    for (item_name, &count) in items {
        if catalog.item_by_name(item_name).map(|item| item.id) == Some(wanted_id) {
            total += count;
        }
    }
    total as f64
}

fn percent(value: i64, maximum: Option<i64>) -> f64 {
    let top = maximum.unwrap_or(0);
    if top > 0 {
        (100.0 * value as f64) / top as f64
    } else {
        100.0
    }
}

fn numeric_property(unit: &SnapshotUnit, attribute: NumericAttribute) -> f64 {
    match attribute {
        NumericAttribute::Hp => unit.hp as f64,
        NumericAttribute::MaxHp => unit.max_hp.unwrap_or(0) as f64,
        NumericAttribute::HpPct => percent(unit.hp, unit.max_hp),
        NumericAttribute::Mp => unit.mp.unwrap_or(0) as f64,
        NumericAttribute::MaxMp => unit.max_mp.unwrap_or(0) as f64,
        NumericAttribute::MpPct => percent(unit.mp.unwrap_or(0), unit.max_mp),
        NumericAttribute::Id => unit.id.unwrap_or(0) as f64,
    }
}

fn has_status(unit: &SnapshotUnit, wanted: &str) -> bool {
    let statuses = unit.status.as_deref().unwrap_or(&[]);
    let buffs = unit.buffs.as_deref().unwrap_or(&[]);
    statuses
        .iter()
        .chain(buffs.iter())
        .any(|status| status == wanted || status.contains(wanted))
}

fn actor_events<'a>(unit: &SnapshotUnit, snapshot: &'a BattleSnapshot) -> Vec<&'a BattleEvent> {
    snapshot
        .events
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|event| event.actor == unit.name)
        .collect()
}

fn matches_ability(event: &BattleEvent, ability: &str) -> bool {
    if ability == "any_magic" {
        event.magic == Some(true)
    } else {
        event.ability == ability
    }
}

fn latest_action<'a>(events: &[&'a BattleEvent]) -> Vec<&'a BattleEvent> {
    let Some(&last) = events.last() else {
        return Vec::new();
    };
    let Some(last_at) = last.at else {
        return vec![last];
    };
    events
        .iter()
        .copied()
        .filter(|event| event.at == Some(last_at))
        .collect()
}

fn used_ability(
    unit: &SnapshotUnit,
    ability: &str,
    window: Option<f64>,
    snapshot: &BattleSnapshot,
) -> bool {
    let events = actor_events(unit, snapshot);
    if let Some(seconds) = window {
        let now = snapshot.seconds.unwrap_or(0.0);
        return events.iter().any(|event| {
            matches_ability(event, ability) && event.at.is_none_or(|at| at >= now - seconds)
        });
    }
    latest_action(&events)
        .iter()
        .any(|event| matches_ability(event, ability))
}

fn countered(unit: &SnapshotUnit, snapshot: &BattleSnapshot) -> bool {
    latest_action(&actor_events(unit, snapshot))
        .iter()
        .any(|event| event.countered == Some(true))
}

fn unit_property<'a>(
    unit: Option<&'a SnapshotUnit>,
    name: &str,
) -> Result<EvalValue<'a>, StrategyError> {
    if name == "alive" {
        return Ok(EvalValue::Boolean(unit.is_some_and(|u| u.hp > 0)));
    }
    let Some(value) = unit else {
        return Ok(if name == "name" {
            EvalValue::String(String::new())
        } else {
            EvalValue::Number(0.0)
        });
    };
    match name {
        "hp" => Ok(EvalValue::Number(value.hp as f64)),
        "max_hp" => Ok(EvalValue::Number(value.max_hp.unwrap_or(0) as f64)),
        "hp_pct" => Ok(EvalValue::Number(percent(value.hp, value.max_hp))),
        "mp" => Ok(EvalValue::Number(value.mp.unwrap_or(0) as f64)),
        "max_mp" => Ok(EvalValue::Number(value.max_mp.unwrap_or(0) as f64)),
        "mp_pct" => Ok(EvalValue::Number(percent(
            value.mp.unwrap_or(0),
            value.max_mp,
        ))),
        "id" => Ok(EvalValue::Number(value.id.unwrap_or(0) as f64)),
        "name" => Ok(EvalValue::String(value.name.clone())),
        _ => Err(StrategyError::new(format!("单位没有属性「{name}」"))),
    }
}

fn apply_unit_member<'a>(
    unit: Option<&'a SnapshotUnit>,
    member: &PathMember,
    snapshot: &'a BattleSnapshot,
) -> Result<EvalValue<'a>, StrategyError> {
    match member {
        PathMember::Property { name } => {
            if name == "countered" {
                return Ok(EvalValue::Boolean(
                    unit.is_some_and(|u| countered(u, snapshot)),
                ));
            }
            unit_property(unit, name)
        }
        PathMember::UnitMethod { name, argument } => {
            let Some(u) = unit else {
                return Ok(EvalValue::Boolean(false));
            };
            let result = match name {
                UnitMethodKind::Has => has_status(u, argument),
                UnitMethodKind::Weak => u
                    .weak
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .any(|e| e == argument),
                UnitMethodKind::Absorbs => u
                    .absorbs
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .any(|e| e == argument),
                UnitMethodKind::Immune => u
                    .immune
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .any(|e| e == argument),
            };
            Ok(EvalValue::Boolean(result))
        }
        PathMember::Used { argument, window } => {
            Ok(EvalValue::Boolean(unit.is_some_and(|u| {
                used_ability(u, argument, *window, snapshot)
            })))
        }
        _ => Err(StrategyError::new("单位上没有这个方法")),
    }
}

fn boss_unit(snapshot: &BattleSnapshot, side: Side) -> EvalValue<'_> {
    let units = units_of(snapshot, side);
    let found = units
        .iter()
        .find(|unit| unit.boss == Some(true) && unit.hp > 0)
        .or_else(|| units.iter().find(|unit| unit.boss == Some(true)));
    EvalValue::Unit { side, unit: found }
}

fn apply_set_member<'a>(
    side: Side,
    member: &PathMember,
    snapshot: &'a BattleSnapshot,
) -> Result<EvalValue<'a>, StrategyError> {
    match member {
        PathMember::Property { name } => {
            let units = units_of(snapshot, side);
            if name == "alive" {
                let count = units.iter().filter(|unit| unit.hp > 0).count();
                return Ok(EvalValue::Number(count as f64));
            }
            if name == "boss" {
                return Ok(boss_unit(snapshot, side));
            }
            if name == "all" {
                return Ok(EvalValue::All { side });
            }
            Err(StrategyError::new(format!("集合没有属性「{name}」")))
        }
        PathMember::Rank { name, attribute } => {
            let mut best: Option<&SnapshotUnit> = None;
            let mut best_value = 0.0_f64;
            for unit in units_of(snapshot, side).iter().filter(|u| u.hp > 0) {
                let value = numeric_property(unit, *attribute);
                let better = match name {
                    RankKind::Lowest => value < best_value,
                    RankKind::Highest => value > best_value,
                };
                if best.is_none() || better {
                    best = Some(unit);
                    best_value = value;
                }
            }
            Ok(EvalValue::Unit { side, unit: best })
        }
        PathMember::Predicate { name, predicate } => {
            let units = units_of(snapshot, side);
            match name {
                PredicateKind::Any => {
                    for unit in units {
                        let ctx = EvalContext {
                            predicate: Some((side, unit)),
                        };
                        if eval_node(predicate, snapshot, &ctx)?.truthiness() {
                            return Ok(EvalValue::Boolean(true));
                        }
                    }
                    Ok(EvalValue::Boolean(false))
                }
                PredicateKind::All => {
                    for unit in units {
                        let ctx = EvalContext {
                            predicate: Some((side, unit)),
                        };
                        if !eval_node(predicate, snapshot, &ctx)?.truthiness() {
                            return Ok(EvalValue::Boolean(false));
                        }
                    }
                    Ok(EvalValue::Boolean(true))
                }
                PredicateKind::Count => {
                    let mut count = 0_usize;
                    for unit in units {
                        let ctx = EvalContext {
                            predicate: Some((side, unit)),
                        };
                        if eval_node(predicate, snapshot, &ctx)?.truthiness() {
                            count += 1;
                        }
                    }
                    Ok(EvalValue::Number(count as f64))
                }
                PredicateKind::First => {
                    for unit in units {
                        let ctx = EvalContext {
                            predicate: Some((side, unit)),
                        };
                        if eval_node(predicate, snapshot, &ctx)?.truthiness() {
                            return Ok(EvalValue::Unit {
                                side,
                                unit: Some(unit),
                            });
                        }
                    }
                    Ok(EvalValue::Unit { side, unit: None })
                }
            }
        }
        _ => Err(StrategyError::new("集合上没有这个方法")),
    }
}

fn apply_battle_member<'a>(
    member: &PathMember,
    snapshot: &'a BattleSnapshot,
) -> Result<EvalValue<'a>, StrategyError> {
    let PathMember::Property { name } = member else {
        return Err(StrategyError::new("战斗上没有这个方法"));
    };
    if name == "seconds" {
        return Ok(EvalValue::Number(snapshot.seconds.unwrap_or(0.0)));
    }
    if name == "boss" {
        let is_boss = snapshot
            .boss
            .unwrap_or_else(|| snapshot.enemies.iter().any(|u| u.boss == Some(true)));
        return Ok(EvalValue::Boolean(is_boss));
    }
    Err(StrategyError::new(format!("战斗没有属性「{name}」")))
}

fn eval_path<'a>(
    path: &PathExpression,
    snapshot: &'a BattleSnapshot,
    context: &EvalContext<'a>,
) -> Result<EvalValue<'a>, StrategyError> {
    let mut value = match &path.head {
        PathHead::SelfUnit => self_unit(snapshot),
        PathHead::Side(side) => EvalValue::Set { side: *side },
        PathHead::Unit { side, selector } => EvalValue::Unit {
            side: *side,
            unit: find_unit(snapshot, *side, selector),
        },
        PathHead::Item { name } => EvalValue::Number(item_count(snapshot, name)),
        PathHead::Turn => EvalValue::Number(snapshot.turn.unwrap_or(1) as f64),
        PathHead::Battle => EvalValue::Battle,
        PathHead::Predicate => match context.predicate {
            Some((side, unit)) => EvalValue::Unit {
                side,
                unit: Some(unit),
            },
            None => self_unit(snapshot),
        },
    };
    for member in &path.members {
        value = match value {
            EvalValue::Set { side } => apply_set_member(side, member, snapshot)?,
            EvalValue::Unit { unit, .. } => apply_unit_member(unit, member, snapshot)?,
            EvalValue::Battle => apply_battle_member(member, snapshot)?,
            EvalValue::Number(_)
            | EvalValue::String(_)
            | EvalValue::Boolean(_)
            | EvalValue::All { .. } => {
                return Err(StrategyError::new("这个值后面不能再取属性"));
            }
        };
    }
    Ok(value)
}

fn eval_node<'a>(
    expression: &Expression,
    snapshot: &'a BattleSnapshot,
    context: &EvalContext<'a>,
) -> Result<EvalValue<'a>, StrategyError> {
    match expression {
        Expression::Number(value) => Ok(EvalValue::Number(*value)),
        Expression::String(value) => Ok(EvalValue::String(value.clone())),
        Expression::Boolean(value) => Ok(EvalValue::Boolean(*value)),
        Expression::Path(path) => eval_path(path, snapshot, context),
        Expression::Not(operand) => Ok(EvalValue::Boolean(
            !eval_node(operand, snapshot, context)?.truthiness(),
        )),
        Expression::And { left, right } => {
            let lhs = eval_node(left, snapshot, context)?.truthiness();
            let result = lhs && eval_node(right, snapshot, context)?.truthiness();
            Ok(EvalValue::Boolean(result))
        }
        Expression::Or { left, right } => {
            let lhs = eval_node(left, snapshot, context)?.truthiness();
            let result = lhs || eval_node(right, snapshot, context)?.truthiness();
            Ok(EvalValue::Boolean(result))
        }
        Expression::Compare { op, left, right } => {
            let lhs = eval_node(left, snapshot, context)?;
            let rhs = eval_node(right, snapshot, context)?;
            Ok(EvalValue::Boolean(compare_values(*op, &lhs, &rhs)?))
        }
    }
}

/// Converts a string to a finite `f64` following ECMAScript `Number(s)` followed by
/// `Number.isFinite(n) ? n : NaN`.
fn js_string_to_finite_number(raw: &str) -> f64 {
    let trimmed = raw.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return 0.0;
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        return parse_unsigned_radix(hex, 16);
    }
    if let Some(bin) = trimmed
        .strip_prefix("0b")
        .or_else(|| trimmed.strip_prefix("0B"))
    {
        return parse_unsigned_radix(bin, 2);
    }
    if let Some(oct) = trimmed
        .strip_prefix("0o")
        .or_else(|| trimmed.strip_prefix("0O"))
    {
        return parse_unsigned_radix(oct, 8);
    }
    if !is_js_decimal_literal(trimmed) {
        return f64::NAN;
    }
    match trimmed.parse::<f64>() {
        Ok(value) if value.is_finite() => value,
        _ => f64::NAN,
    }
}

fn parse_unsigned_radix(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return f64::NAN;
    }
    let mut acc = 0.0_f64;
    let base = radix as f64;
    for ch in digits.chars() {
        if let Some(digit) = ch.to_digit(radix) {
            acc = acc * base + digit as f64;
        }
    }
    if acc.is_finite() { acc } else { f64::NAN }
}

fn is_js_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    if matches!(bytes.get(index), Some(b'+' | b'-')) {
        index += 1;
    }
    let int_start = index;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    let has_int = index > int_start;
    let mut has_frac = false;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let frac_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        has_frac = index > frac_start;
    }
    if !has_int && !has_frac {
        return false;
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        let exp_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == exp_start {
            return false;
        }
    }
    index == bytes.len()
}

fn unit_name<'a>(value: &'a EvalValue<'a>) -> Option<&'a str> {
    match value {
        EvalValue::Unit { unit, .. } => Some(unit.map_or("", |u| u.name.as_str())),
        _ => None,
    }
}

fn as_number(value: &EvalValue<'_>) -> Result<f64, StrategyError> {
    match value {
        EvalValue::Number(number) => Ok(*number),
        EvalValue::Boolean(flag) => Ok(if *flag { 1.0 } else { 0.0 }),
        EvalValue::String(text) => Ok(js_string_to_finite_number(text)),
        EvalValue::Unit { .. } => Err(StrategyError::new("不能拿单位和数字比大小")),
        EvalValue::Set { .. } | EvalValue::All { .. } | EvalValue::Battle => {
            Err(StrategyError::new("这个值不能比大小"))
        }
    }
}

fn equal_values(left: &EvalValue<'_>, right: &EvalValue<'_>) -> Result<bool, StrategyError> {
    let left_unit = unit_name(left);
    let right_unit = unit_name(right);
    if left_unit.is_some() || right_unit.is_some() {
        return Ok(left_unit.is_some() && right_unit.is_some() && left_unit == right_unit);
    }
    match (left, right) {
        (EvalValue::String(a), EvalValue::String(b)) => return Ok(a == b),
        (EvalValue::String(_), _) | (_, EvalValue::String(_)) => return Ok(false),
        (EvalValue::Boolean(a), EvalValue::Boolean(b)) => return Ok(a == b),
        _ => {}
    }
    Ok(as_number(left)? == as_number(right)?)
}

fn compare_values(
    op: CompareOp,
    left: &EvalValue<'_>,
    right: &EvalValue<'_>,
) -> Result<bool, StrategyError> {
    match op {
        CompareOp::Eq => equal_values(left, right),
        CompareOp::Ne => Ok(!equal_values(left, right)?),
        CompareOp::Lt | CompareOp::Le | CompareOp::Gt | CompareOp::Ge => {
            if let (EvalValue::String(a), EvalValue::String(b)) = (left, right) {
                let order = a.cmp(b);
                return Ok(match op {
                    CompareOp::Lt => order.is_lt(),
                    CompareOp::Le => order.is_le(),
                    CompareOp::Gt => order.is_gt(),
                    CompareOp::Ge => order.is_ge(),
                    CompareOp::Eq | CompareOp::Ne => false,
                });
            }
            let a = as_number(left)?;
            let b = as_number(right)?;
            Ok(match op {
                CompareOp::Lt => a < b,
                CompareOp::Le => a <= b,
                CompareOp::Gt => a > b,
                CompareOp::Ge => a >= b,
                CompareOp::Eq | CompareOp::Ne => false,
            })
        }
    }
}

/// Parses and evaluates an expression string against one [`BattleSnapshot`].
pub fn evaluate(expression: &str, snapshot: &BattleSnapshot) -> Result<Evaluation, StrategyError> {
    let parsed = parse_expression(expression)?;
    evaluate_expression(&parsed, snapshot)
}

/// Evaluates an already-parsed [`Expression`] against one [`BattleSnapshot`].
pub fn evaluate_expression(
    expression: &Expression,
    snapshot: &BattleSnapshot,
) -> Result<Evaluation, StrategyError> {
    let ctx = EvalContext { predicate: None };
    Ok(eval_node(expression, snapshot, &ctx)?.into_owned(snapshot))
}

/// Resolves the unit or whole side named by a rule's `to` text, or `None` when it names nobody
/// (a missing unit, a non-unit value, or an absent/blank `to`, where the game's default cursor
/// decides).
pub fn resolve_target(
    to: Option<&str>,
    snapshot: &BattleSnapshot,
) -> Result<Option<Target>, StrategyError> {
    let Some(source) = to else {
        return Ok(None);
    };
    if source.trim().is_empty() {
        return Ok(None);
    }
    let parsed = parse_expression(source)?;
    resolve_target_expression(&parsed, snapshot)
}

/// Resolves the unit or whole side named by a parsed `to` [`Expression`].
pub fn resolve_target_expression(
    to: &Expression,
    snapshot: &BattleSnapshot,
) -> Result<Option<Target>, StrategyError> {
    let value = evaluate_expression(to, snapshot)?;
    Ok(match value {
        Evaluation::Unit {
            side,
            unit: Some(unit),
        } => Some(Target::Unit { side, unit }),
        Evaluation::Set { side } | Evaluation::All { side } => Some(Target::All { side }),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ffpr_data::shared::js_round;

    use super::{Evaluation, ExpressionError, Target, evaluate, parse_expression, resolve_target};
    use crate::battle::rules::types::{BattleEvent, BattleSnapshot, Side, SnapshotUnit};

    fn snapshot() -> BattleSnapshot {
        BattleSnapshot {
            actor: Some("角色甲".to_owned()),
            turn: Some(3),
            seconds: Some(100.0),
            boss: Some(true),
            allies: vec![
                SnapshotUnit {
                    name: "角色甲".to_owned(),
                    hp: 40,
                    max_hp: Some(100),
                    mp: Some(10),
                    max_mp: Some(30),
                    status: Some(vec!["毒".to_owned(), "测试护盾".to_owned()]),
                    buffs: Some(vec!["再生".to_owned()]),
                    weak: Some(vec!["火".to_owned()]),
                    absorbs: Some(vec!["冰".to_owned()]),
                    immune: Some(vec!["雷".to_owned()]),
                    ..SnapshotUnit::default()
                },
                SnapshotUnit {
                    name: "角色乙".to_owned(),
                    hp: 0,
                    max_hp: Some(80),
                    mp: Some(0),
                    max_mp: Some(20),
                    ..SnapshotUnit::default()
                },
                SnapshotUnit {
                    name: "角色丙".to_owned(),
                    hp: 80,
                    max_hp: Some(80),
                    mp: Some(5),
                    max_mp: Some(20),
                    ..SnapshotUnit::default()
                },
            ],
            enemies: vec![
                SnapshotUnit {
                    name: "测试首领".to_owned(),
                    id: Some(9001),
                    hp: 200,
                    max_hp: Some(200),
                    mp: Some(50),
                    max_mp: Some(50),
                    weak: Some(vec!["冰".to_owned()]),
                    absorbs: Some(vec!["火".to_owned()]),
                    immune: Some(vec!["雷".to_owned()]),
                    boss: Some(true),
                    ..SnapshotUnit::default()
                },
                SnapshotUnit {
                    name: "测试随从".to_owned(),
                    id: Some(9002),
                    hp: 100,
                    max_hp: Some(100),
                    status: Some(vec!["反射".to_owned()]),
                    weak: Some(vec!["圣".to_owned()]),
                    ..SnapshotUnit::default()
                },
                SnapshotUnit {
                    name: "测试小怪".to_owned(),
                    id: Some(9003),
                    hp: 0,
                    max_hp: Some(10),
                    ..SnapshotUnit::default()
                },
            ],
            items: Some(BTreeMap::from([
                ("不死鸟之尾".to_owned(), 2),
                ("解毒药".to_owned(), 1),
            ])),
            events: Some(vec![
                BattleEvent {
                    at: Some(90.0),
                    actor: "测试首领".to_owned(),
                    target: Some("角色甲".to_owned()),
                    ability: "测试火球".to_owned(),
                    magic: Some(true),
                    countered: None,
                },
                BattleEvent {
                    at: Some(95.0),
                    actor: "角色甲".to_owned(),
                    target: Some("角色乙".to_owned()),
                    ability: "治疗".to_owned(),
                    magic: None,
                    countered: None,
                },
                BattleEvent {
                    at: Some(96.0),
                    actor: "测试随从".to_owned(),
                    target: Some("角色甲".to_owned()),
                    ability: "攻击".to_owned(),
                    magic: None,
                    countered: Some(true),
                },
            ]),
            ..BattleSnapshot::default()
        }
    }

    fn eval_bool(expr: &str, snap: &BattleSnapshot) -> Result<bool, Box<dyn std::error::Error>> {
        match evaluate(expr, snap)? {
            Evaluation::Boolean(flag) => Ok(flag),
            other => Err(format!("expected boolean, got {other:?}").into()),
        }
    }

    fn eval_num(expr: &str, snap: &BattleSnapshot) -> Result<f64, Box<dyn std::error::Error>> {
        match evaluate(expr, snap)? {
            Evaluation::Number(n) => Ok(n),
            other => Err(format!("expected number, got {other:?}").into()),
        }
    }

    fn eval_str(expr: &str, snap: &BattleSnapshot) -> Result<String, Box<dyn std::error::Error>> {
        match evaluate(expr, snap)? {
            Evaluation::String(s) => Ok(s),
            other => Err(format!("expected string, got {other:?}").into()),
        }
    }

    fn unit_name(
        expr: &str,
        snap: &BattleSnapshot,
    ) -> Result<Option<String>, Box<dyn std::error::Error>> {
        match evaluate(expr, snap)? {
            Evaluation::Unit { unit, .. } => Ok(unit.map(|u| u.name)),
            other => Err(format!("not a unit: {other:?}").into()),
        }
    }

    fn target_name(
        to: &str,
        snap: &BattleSnapshot,
    ) -> Result<Option<String>, Box<dyn std::error::Error>> {
        Ok(match resolve_target(Some(to), snap)? {
            Some(Target::Unit { unit, .. }) => Some(unit.name),
            _ => None,
        })
    }

    #[test]
    fn not_binds_tighter_than_and_and_and_tighter_than_or() -> Result<(), Box<dyn std::error::Error>>
    {
        let s = snapshot();
        assert!(!eval_bool("not false and false or false", &s)?);
        assert!(eval_bool("true or false and false", &s)?);
        assert!(!eval_bool("not false and false", &s)?);
        assert!(!eval_bool("(true or false) and false", &s)?);
        assert!(eval_bool("not (false and false)", &s)?);
        assert!(!eval_bool("not self.hp == 40", &s)?);
        assert!(eval_bool("not self.hp == 30", &s)?);
        Ok(())
    }

    #[test]
    fn every_numeric_unit_property_reads_the_snapshot() -> Result<(), Box<dyn std::error::Error>> {
        let s = snapshot();
        assert_eq!(eval_num("self.hp", &s)?, 40.0);
        assert_eq!(eval_num("self.max_hp", &s)?, 100.0);
        assert_eq!(eval_num("self.hp_pct", &s)?, 40.0);
        assert_eq!(eval_num("self.mp", &s)?, 10.0);
        assert_eq!(eval_num("self.max_mp", &s)?, 30.0);
        assert_eq!(js_round(eval_num("self.mp_pct", &s)?), 33.0);
        assert_eq!(eval_num("self.id", &s)?, 0.0);
        assert_eq!(eval_num("enemy(9001).id", &s)?, 9001.0);
        assert_eq!(eval_str("enemy(9001).name", &s)?, "测试首领");
        Ok(())
    }

    #[test]
    fn alive_is_true_only_while_hp_is_above_zero() -> Result<(), Box<dyn std::error::Error>> {
        let s = snapshot();
        assert!(eval_bool("self.alive", &s)?);
        assert!(!eval_bool("ally(角色乙).alive", &s)?);
        assert!(!eval_bool("enemy(测试小怪).alive", &s)?);
        Ok(())
    }

    #[test]
    fn a_missing_name_reads_as_zero_hp_not_alive_empty_name()
    -> Result<(), Box<dyn std::error::Error>> {
        let s = snapshot();
        assert_eq!(eval_num("ally(不存在).hp", &s)?, 0.0);
        assert_eq!(eval_num("ally(不存在).mp", &s)?, 0.0);
        assert_eq!(eval_num("enemy(不存在).max_hp", &s)?, 0.0);
        assert!(!eval_bool("ally(不存在).alive", &s)?);
        assert_eq!(eval_str("ally(不存在).name", &s)?, "");
        Ok(())
    }

    #[test]
    fn any_all_count_and_first_include_fallen_units_alive_counts_only_living()
    -> Result<(), Box<dyn std::error::Error>> {
        let s = snapshot();
        assert_eq!(eval_num("ally.alive", &s)?, 2.0);
        assert_eq!(eval_num("enemy.alive", &s)?, 2.0);
        assert_eq!(eval_num("ally.count(not alive)", &s)?, 1.0);
        assert!(eval_bool("ally.any(not alive)", &s)?);
        assert!(eval_bool("enemy.any(not alive)", &s)?);
        assert_eq!(eval_num("enemy.count(not alive)", &s)?, 1.0);
        assert!(!eval_bool("ally.all(alive)", &s)?);
        assert!(!eval_bool("enemy.all(alive)", &s)?);
        assert!(eval_bool("ally.any(hp_pct < 50)", &s)?);
        assert_eq!(eval_num("ally.count(alive and hp_pct < 50)", &s)?, 1.0);
        assert_eq!(
            unit_name("ally.first(not alive)", &s)?,
            Some("角色乙".to_owned())
        );
        Ok(())
    }

    #[test]
    fn lowest_and_highest_only_consider_living_units_and_keep_the_first_tie()
    -> Result<(), Box<dyn std::error::Error>> {
        let s = snapshot();
        assert_eq!(
            unit_name("ally.lowest(hp_pct)", &s)?,
            Some("角色甲".to_owned())
        );
        assert_eq!(
            unit_name("ally.highest(hp)", &s)?,
            Some("角色丙".to_owned())
        );
        assert_eq!(
            unit_name("enemy.lowest(hp)", &s)?,
            Some("测试随从".to_owned())
        );
        assert_eq!(
            unit_name("enemy.highest(max_hp)", &s)?,
            Some("测试首领".to_owned())
        );
        assert_eq!(
            unit_name("enemy.first(weak(冰))", &s)?,
            Some("测试首领".to_owned())
        );
        assert_eq!(unit_name("enemy.boss", &s)?, Some("测试首领".to_owned()));
        Ok(())
    }

    #[test]
    fn comparing_a_unit_set_all_or_battle_with_a_number_is_a_parse_error() {
        let err = parse_expression("ally.lowest(hp_pct) < 30").err();
        assert!(err.is_some());
        if let Some(error) = err {
            assert!(error.message.contains("不是数"));
            assert!(error.message.contains("ally.lowest(hp_pct).hp_pct < 30"));
            assert!(error.message.contains("ally.any(hp_pct < 30)"));
        }

        for bad in [
            "30 > enemy.highest(hp)",
            "ally < 2",
            "ally.all < 2",
            "battle < 2",
        ] {
            let err = parse_expression(bad).err();
            assert!(
                err.as_ref().is_some_and(|e| e.message.contains("不是数")),
                "expected 不是数 for {bad}, got {err:?}"
            );
        }
    }

    #[test]
    fn a_ranked_units_numeric_property_reads_and_compares() -> Result<(), Box<dyn std::error::Error>>
    {
        let s = snapshot();
        assert!(parse_expression("ally.lowest(hp_pct).hp_pct < 30").is_ok());
        assert!(!eval_bool("ally.lowest(hp_pct).hp_pct < 30", &s)?);
        assert!(eval_bool("ally.lowest(hp_pct).hp_pct < 50", &s)?);
        Ok(())
    }

    #[test]
    fn set_methods_count_the_units_that_match_a_predicate() -> Result<(), Box<dyn std::error::Error>>
    {
        let s = snapshot();
        assert_eq!(eval_num("enemy.count(weak(冰))", &s)?, 1.0);
        assert_eq!(eval_num(r#"enemy.count(name == "测试随从")"#, &s)?, 1.0);
        assert!(eval_bool("enemy.any(has(反射))", &s)?);
        assert_eq!(eval_num("enemy.count(alive and has(反射))", &s)?, 1.0);
        Ok(())
    }

    #[test]
    fn has_reads_statuses_and_buffs_weakness_absorb_and_immunity_read_resistances()
    -> Result<(), Box<dyn std::error::Error>> {
        let s = snapshot();
        assert!(eval_bool("self.has(毒)", &s)?);
        assert!(eval_bool("self.has(测试护盾)", &s)?);
        assert!(eval_bool("self.has(再生)", &s)?);
        assert!(!eval_bool("self.has(沉默)", &s)?);
        assert!(eval_bool("self.weak(火)", &s)?);
        assert!(eval_bool("self.absorbs(冰)", &s)?);
        assert!(eval_bool("self.immune(雷)", &s)?);
        assert!(eval_bool("enemy(测试首领).weak(冰)", &s)?);
        assert!(eval_bool("enemy(测试首领).absorbs(火)", &s)?);
        assert!(eval_bool("enemy(测试首领).immune(雷)", &s)?);
        Ok(())
    }

    #[test]
    fn used_reads_the_latest_action_or_a_seconds_window_when_given()
    -> Result<(), Box<dyn std::error::Error>> {
        let s = snapshot();
        assert!(eval_bool("self.used(治疗)", &s)?);
        assert!(eval_bool("self.used(治疗, 10)", &s)?);
        assert!(!eval_bool("self.used(治疗, 2)", &s)?);
        assert!(!eval_bool("self.used(any_magic)", &s)?);
        assert!(eval_bool("enemy(测试首领).used(any_magic)", &s)?);
        assert!(!eval_bool("enemy(测试首领).used(any_magic, 5)", &s)?);
        assert!(eval_bool("enemy(测试首领).used(any_magic, 20)", &s)?);
        Ok(())
    }

    #[test]
    fn countered_reads_whether_the_latest_action_was_a_counter()
    -> Result<(), Box<dyn std::error::Error>> {
        let s = snapshot();
        assert!(!eval_bool("self.countered", &s)?);
        assert!(eval_bool("enemy(测试随从).countered", &s)?);
        Ok(())
    }

    #[test]
    fn items_turn_and_battle_fields_read_the_rest_of_the_snapshot()
    -> Result<(), Box<dyn std::error::Error>> {
        let s = snapshot();
        assert_eq!(eval_num("item(不死鸟之尾)", &s)?, 2.0);
        assert_eq!(eval_num("item(解毒药)", &s)?, 1.0);
        assert_eq!(eval_num("item(不存在)", &s)?, 0.0);
        assert_eq!(eval_num("turn", &s)?, 3.0);
        assert_eq!(eval_num("battle.seconds", &s)?, 100.0);
        assert!(eval_bool("battle.boss", &s)?);
        let not_boss = BattleSnapshot {
            boss: Some(false),
            ..s.clone()
        };
        assert!(!eval_bool("battle.boss", &not_boss)?);
        assert_eq!(eval_num("ally.first(not alive).hp", &s)?, 0.0);
        Ok(())
    }

    #[test]
    fn bad_expressions_name_the_character_position_and_suggest_a_close_method() {
        assert_eq!(
            parse_expression("self.hass(毒)"),
            Err(ExpressionError::new("不认识的方法 hass,是不是 has?", 6))
        );
        assert!(
            parse_expression("hpp < 1")
                .err()
                .is_some_and(|e| e.message.contains("不认识的开头 hpp"))
        );
        assert!(
            parse_expression("(self.hp < 40")
                .err()
                .is_some_and(|e| e.message.contains("这里要写「)」"))
        );
        assert!(
            parse_expression("self.hp + 1")
                .err()
                .is_some_and(|e| e.message.contains("不认识的符号「+」"))
        );
        assert!(
            parse_expression("self.weak(木)")
                .err()
                .is_some_and(|e| e.message.contains("属性「木」不认识"))
        );
    }

    #[test]
    fn resolve_target_handles_every_target_spelling() -> Result<(), Box<dyn std::error::Error>> {
        let s = snapshot();
        assert_eq!(target_name("self", &s)?, Some("角色甲".to_owned()));
        assert_eq!(
            target_name("ally.lowest(hp_pct)", &s)?,
            Some("角色甲".to_owned())
        );
        assert_eq!(target_name("ally(角色丙)", &s)?, Some("角色丙".to_owned()));
        assert_eq!(
            target_name("ally.first(has(毒))", &s)?,
            Some("角色甲".to_owned())
        );
        assert_eq!(
            target_name("ally.first(not alive)", &s)?,
            Some("角色乙".to_owned())
        );
        assert_eq!(
            target_name("enemy(测试随从)", &s)?,
            Some("测试随从".to_owned())
        );
        assert_eq!(
            target_name("enemy.lowest(hp)", &s)?,
            Some("测试随从".to_owned())
        );
        assert_eq!(
            target_name("enemy.first(weak(冰))", &s)?,
            Some("测试首领".to_owned())
        );
        assert_eq!(target_name("enemy.boss", &s)?, Some("测试首领".to_owned()));
        assert_eq!(target_name("ally(角色乙)", &s)?, Some("角色乙".to_owned()));
        assert_eq!(target_name("ally(不存在)", &s)?, None);
        assert_eq!(target_name("battle.seconds", &s)?, None);
        assert_eq!(resolve_target(None, &s)?, None);
        Ok(())
    }

    #[test]
    fn enemy_all_and_ally_all_resolve_to_the_whole_side() -> Result<(), Box<dyn std::error::Error>>
    {
        let s = snapshot();
        assert_eq!(
            resolve_target(Some("enemy.all"), &s)?,
            Some(Target::All { side: Side::Enemy })
        );
        assert_eq!(
            resolve_target(Some("ally.all"), &s)?,
            Some(Target::All { side: Side::Ally })
        );
        assert_eq!(
            resolve_target(Some("enemy"), &s)?,
            Some(Target::All { side: Side::Enemy })
        );
        Ok(())
    }

    #[test]
    fn lexer_and_parser_edge_cases_match_js_error_messages_and_positions() {
        assert_eq!(
            parse_expression("self.hp = 1"),
            Err(ExpressionError::new(
                "不认识的符号「=」;比较符是 < <= == != >= >",
                9
            ))
        );
        assert_eq!(
            parse_expression("self.hp ! 1"),
            Err(ExpressionError::new(
                "不认识的符号「!」;比较符是 < <= == != >= >",
                9
            ))
        );
        assert_eq!(
            parse_expression(r#"self.name == "未结束"#),
            Err(ExpressionError::new("字符串没有结束", 14))
        );
        assert_eq!(
            parse_expression("self.hp 123"),
            Err(ExpressionError::new("多了「123」", 9))
        );
        assert_eq!(
            parse_expression("ally.boss"),
            Err(ExpressionError::new("只有敌人集合有首领", 6))
        );
        assert_eq!(
            parse_expression("self.hp.x"),
            Err(ExpressionError::new("hp 后面不能再写属性", 8))
        );
        assert_eq!(
            parse_expression("turn.x"),
            Err(ExpressionError::new("turn 后面不能再写属性", 5))
        );
        assert_eq!(
            parse_expression("item(4).x"),
            Err(ExpressionError::new("item(...) 后面不能再写属性", 8))
        );
        assert_eq!(
            parse_expression("ally.any(hp.x)"),
            Err(ExpressionError::new("数字 后面不能再写属性", 13))
        );
        assert_eq!(
            parse_expression("enemy(-1)"),
            Err(ExpressionError::new(
                "编号要写成非负整数,比如 enemy(282)",
                7
            ))
        );
        assert_eq!(
            parse_expression("enemy(1.5)"),
            Err(ExpressionError::new(
                "编号要写成非负整数,比如 enemy(282)",
                7
            ))
        );
        assert_eq!(
            parse_expression("self.used(治疗, -5)"),
            Err(ExpressionError::new(
                "used(...) 的第二个参数要是秒数,比如 used(治疗, 30)",
                15
            ))
        );
        assert_eq!(
            parse_expression("ally.lowest(bad)"),
            Err(ExpressionError::new(
                "不认识的属性 bad;能用:hp、max_hp、hp_pct、mp、max_mp、mp_pct、id",
                13
            ))
        );
    }

    #[test]
    fn js_number_string_and_unit_comparison_semantics_match_ts()
    -> Result<(), Box<dyn std::error::Error>> {
        let s = snapshot();
        assert!(eval_bool(r#""\n\t\r\"\\" == "\n\t\r\"\\""#, &s)?);
        assert!(eval_bool("self == ally(角色甲)", &s)?);
        assert!(eval_bool("ally(不存在) == enemy(不存在)", &s)?);
        assert!(!eval_bool(r#"self == "角色甲""#, &s)?);
        assert!(!eval_bool(r#""40" == 40"#, &s)?);
        assert!(eval_bool("true == 1", &s)?);
        assert!(eval_bool("false == 0", &s)?);
        assert!(eval_bool(r#""10" > 2"#, &s)?);
        assert!(eval_bool(r#""" < 1"#, &s)?);
        assert!(eval_bool(r#""0x10" >= 16"#, &s)?);
        assert!(!eval_bool(r#""abc" < 1"#, &s)?);
        assert!(!eval_bool(r#""Infinity" > 0"#, &s)?);
        assert!(!eval_bool("false and (ally == 1)", &s)?);
        assert!(eval_bool("true or (ally == 1)", &s)?);
        assert_eq!(
            evaluate("ally == 1", &s).err().map(|e| e.message),
            Some("这个值不能比大小".to_owned())
        );
        // Latest action sharing timestamp: both events count as latest.
        let mut with_counter = s.clone();
        with_counter.events = Some(vec![
            BattleEvent {
                at: Some(50.0),
                actor: "测试首领".to_owned(),
                target: Some("角色甲".to_owned()),
                ability: "冰冻".to_owned(),
                magic: Some(true),
                countered: Some(false),
            },
            BattleEvent {
                at: Some(50.0),
                actor: "测试首领".to_owned(),
                target: Some("角色甲".to_owned()),
                ability: "反击".to_owned(),
                magic: Some(false),
                countered: Some(true),
            },
        ]);
        assert!(eval_bool("enemy(测试首领).used(冰冻)", &with_counter)?);
        assert!(eval_bool("enemy(测试首领).countered", &with_counter)?);
        Ok(())
    }
}
