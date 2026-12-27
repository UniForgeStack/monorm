//! Tokens and syntax tree of the schema language (`.prisma` files).
//!
//! The grammar is Prisma's, with our attributes and blocks added (see
//! `docs/schema/prisma-syntax.md`):
//!
//! ```text
//! file      := item*
//! item      := "model" IDENT "{" member* "}"
//!            | "type" IDENT "{" member* "}"         (a nested type; members as in a model)
//!            | "type" IDENT "=" member_type ("|" member_type)* attr*   (a named union, on one line)
//!            | "type" IDENT "=" NAME ("[]" | "?")* attr*   (a named list, on one line; a host with [`LiteralHint::Union`])
//!            | "type" IDENT "=" operator ("[]" | "?")* attr*   (a type made from another type, on one line; a host with [`LiteralHint::Union`])
//!            | "enum" IDENT "{" (IDENT attr* | "@@" NAME args?)* "}"
//!            | "datasource" IDENT "{" prop* "}"
//!            | "app" "settings" "{" prop* "}"        (the app block: label, prefix, managed, migrations)
//!            | "generator" IDENT "{" prop* "}"      (only `extensions = [...]` is read)
//!            | "function" IDENT "{" prop* "}"
//!            | "import" STRING
//! prop      := IDENT "=" value
//! member    := IDENT type attr*                  (a field or relation, on one line)
//!            | "@@" NAME args?                    (a model attribute, on one line)
//!            | "..." NAME                         (a spread of `Name` or `label.Name`, on one line)
//! type      := NAME args? "[]"? "?"?              (`Name` or `label.Name`)
//!            | NAME args? ("[]" | "?")*           (read left to right, no `??`; only with `LiteralHint::Union`)
//!            | operator ("[]" | "?")*             (only with `LiteralHint::Union`)
//!            | STRING "?"?                        (a string literal: the only value of the field)
//! member_type := NAME | STRING                    (`Name` or `label.Name`, or a string literal)
//! operator  := NAME "<" (NAME | STRING | operator) ("[]" | "?")* ("," IDENT)* ">"   (`Name<Target, field>`; the reader of the tree knows the names)
//! attr      := "@" NAME args?
//! NAME      := IDENT ("." IDENT)*                 (`map`, `db.VarChar`)
//! args      := "(" (arg ("," arg)*)? ","? ")"
//! arg       := IDENT ":" value | value
//! value     := STRING | NUMBER | "true" | "false"
//!            | IDENT ("." IDENT)* args?           (names and calls: Cascade, now(), raw("..."))
//!            | "[" (value ("," value)*)? ","? "]"
//!            | "{" (key ":" value ("," key ":" value)*)? ","? "}"
//!            | "(" value ")"                        (a group, in expressions)
//!            | value "." IDENT args?                (a method call, in expressions)
//!            | ("-" | "~") value                    (negation, not)
//!            | value OP value                       (OP: * / + - == != < <= > >= & |)
//! ```
//!
//! The operators bind, tightest first: methods, unary `-`, `* /`, `+ -`, comparisons, `~`, `&`, `|`.
//! Comparisons do not chain. An expression stays on one line. `parse_expression` parses one.
//! Expressions and types have at most [`MAX_NESTING`] nested levels; each operator of a chain
//! `a + b + c` is a level.
//!
//! Strings are `"..."` with `\"`, `\\`, `\n`, `\t` escapes, or `"""..."""` taken
//! verbatim (for SQL bodies). Comments are `// ...`.
//!
//! Two rules keep a file stable under the Prisma formatter (format-on-save):
//! each field and each attribute is on one line, and `"""` only appears in the
//! `key = value` blocks (`function`, `datasource`), never inside a model.

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
    /// The source length from here to the end of the operand, when it is on one line; else 0.
    pub len: u32,
}

impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

#[derive(Debug)]
pub struct Error {
    pub pos: Pos,
    pub msg: String,
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn err<T>(pos: Pos, msg: impl Into<String>) -> Result<T> {
    Err(Error { pos, msg: msg.into() })
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    /// `"""..."""`
    Text(String),
    Num(String),
    Punct(&'static str),
    Eof,
}

#[derive(Clone)]
struct Lexer<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    rest: &'a str,
    pos: Pos,
    /// The text of the `///` lines directly above the last token.
    doc: Option<String>,
}

impl<'a> Lexer<'a> {
    fn bump(&mut self) -> Option<char> {
        let c = self.chars.next()?;
        self.rest = &self.rest[c.len_utf8()..];
        if c == '\n' {
            self.pos.line += 1;
            self.pos.col = 1;
        } else {
            self.pos.col += 1;
        }
        Some(c)
    }

    /// Skip white space and comments, and keep the `///` lines that are directly above what follows.
    fn skip_trivia(&mut self) {
        let mut lines: Vec<&str> = vec![];
        // A comment after code on the same line documents nothing.
        let mut own_line = self.pos.col == 1;
        let mut breaks = 0;
        loop {
            match self.chars.peek() {
                Some(c) if c.is_whitespace() => {
                    if *c == '\n' {
                        own_line = true;
                        breaks += 1;
                        // An empty line.
                        if breaks == 2 {
                            lines.clear();
                        }
                    }
                    self.bump();
                }
                Some('/') if self.rest.starts_with("//") => {
                    let line: &'a str = self.rest.split('\n').next().unwrap_or_default();
                    if own_line {
                        match line.strip_prefix("///").filter(|text| !text.starts_with('/')) {
                            Some(text) => lines.push(text.strip_prefix(' ').unwrap_or(text).trim_end()),
                            None => lines.clear(),
                        }
                        breaks = 0;
                    }
                    while self.chars.peek().is_some_and(|c| *c != '\n') {
                        self.bump();
                    }
                }
                _ => break,
            }
        }
        self.doc = Some(lines.join("\n")).filter(|text| !text.trim().is_empty());
    }

    fn next(&mut self) -> Result<(Pos, Tok)> {
        self.skip_trivia();
        let pos = self.pos;
        let Some(&c) = self.chars.peek() else { return Ok((pos, Tok::Eof)) };
        if c.is_alphabetic() || c == '_' {
            let mut s = String::new();
            while let Some(&c) = self.chars.peek() {
                if c.is_alphanumeric() || c == '_' {
                    s.push(c);
                    self.bump();
                } else {
                    break;
                }
            }
            return Ok((pos, Tok::Ident(s)));
        }
        if c.is_ascii_digit() {
            let mut s = String::new();
            s.push(c);
            self.bump();
            while let Some(&c) = self.chars.peek() {
                if c.is_ascii_digit() || c == '.' || c == '_' || c == 'e' || c == 'E' {
                    if c != '_' {
                        s.push(c);
                    }
                    self.bump();
                } else {
                    break;
                }
            }
            if s.parse::<f64>().is_err() {
                return err(pos, format!("invalid number {s}"));
            }
            return Ok((pos, Tok::Num(s)));
        }
        if c == '"' {
            if self.rest.starts_with("\"\"\"") {
                for _ in 0..3 {
                    self.bump();
                }
                let Some(end) = self.rest.find("\"\"\"") else {
                    return err(pos, "unterminated \"\"\" string");
                };
                let body = self.rest[..end].to_owned();
                for _ in 0..body.chars().count() + 3 {
                    self.bump();
                }
                return Ok((pos, Tok::Text(dedent(&body))));
            }
            self.bump();
            let mut s = String::new();
            loop {
                match self.bump() {
                    None | Some('\n') => return err(pos, "unterminated string"),
                    Some('"') => break,
                    Some('\\') => match self.bump() {
                        Some('n') => s.push('\n'),
                        Some('t') => s.push('\t'),
                        Some(c @ ('"' | '\\')) => s.push(c),
                        other => return err(self.pos, format!("unknown escape \\{}", other.unwrap_or(' '))),
                    },
                    Some(c) => s.push(c),
                }
            }
            return Ok((pos, Tok::Str(s)));
        }
        for p in [
            "@@", "[]", "==", "!=", "<=", ">=", "@", "{", "}", "(", ")", "[", "]", ",", ":", "?", "...", ".", "=", "-", "<", ">", "&", "|",
            "~", "+", "*", "/",
        ] {
            if self.rest.starts_with(p) {
                for _ in 0..p.len() {
                    self.bump();
                }
                return Ok((pos, Tok::Punct(p)));
            }
        }
        err(pos, format!("unexpected character {c:?}"))
    }
}

/// Strips the common indentation of a `"""` block and its first / last blank lines.
fn dedent(s: &str) -> String {
    let lines: Vec<&str> = s.lines().collect();
    let indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    let mut out: Vec<&str> = lines.iter().map(|l| if l.len() >= indent { &l[indent..] } else { l.trim() }).collect();
    while out.first().is_some_and(|l| l.trim().is_empty()) {
        out.remove(0);
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out.join("\n")
}

// ---------------------------------------------------------------------------------------
// Syntax tree
// ---------------------------------------------------------------------------------------

/// A binary operator of an expression. `|` and `&` are the boolean operators.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Or => "|",
            BinOp::And => "&",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Str(String),
    Num(String),
    Bool(bool),
    /// `name`, `Cascade`, `now()`, `raw("...")`, `created_at(sort: Desc)`
    Path(Path, Option<Args>),
    /// `-created_at`: a descending index key; an expression reads it as a negation. The position is the operand's.
    Desc(Box<(Pos, Value)>),
    List(Vec<(Pos, Value)>),
    Object(Vec<(String, Pos, Value)>),
    /// `a == 1`, `a & b`: the position is the operator's.
    Binary(BinOp, Pos, Box<(Pos, Value)>, Box<(Pos, Value)>),
    /// `~a`
    Not(Pos, Box<(Pos, Value)>),
    /// `-(a + b)`; `-a` is `Desc`, which an expression reads as a negation.
    Neg(Pos, Box<(Pos, Value)>),
    /// `lower(name).startswith("a")`: a method on a call or a group. A method on a plain
    /// name is part of its `Path`.
    Method(Box<(Pos, Value)>, String, Pos, Args),
}

/// A dotted name. The parser keeps where each name is (`a . b` has spaces); a path that the
/// compiler writes has no positions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Path {
    names: Vec<String>,
    positions: Vec<Pos>,
}

impl Path {
    pub fn new(names: Vec<String>) -> Self {
        Path { names, positions: vec![] }
    }

    pub fn as_slice(&self) -> &[String] {
        &self.names
    }

    /// The position of name `i`, with its source length.
    pub fn position(&self, i: usize) -> Option<Pos> {
        self.positions.get(i).copied()
    }
}

impl std::ops::Deref for Path {
    type Target = [String];

    fn deref(&self) -> &[String] {
        &self.names
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Args {
    pub pos: Pos,
    pub positional: Vec<(Pos, Value)>,
    pub named: Vec<(String, Pos, Value)>,
    /// The position and source extent of each value in `named`, in the same order.
    pub named_values: Vec<Pos>,
}

#[derive(Debug, Clone)]
pub struct Attr {
    pub pos: Pos,
    /// `id`, `default`, `db.VarChar`, ...
    pub name: String,
    pub args: Args,
}

#[derive(Debug)]
pub struct TypeRef {
    pub pos: Pos,
    /// The written name; empty for a literal.
    pub name: String,
    /// The value of a string literal type (`kind "cat"`), which has no name.
    pub literal: Option<String>,
    /// `Name<...>`: the form with the target; `name` is its name too. `None` in a schema that refuses it.
    pub operator: Option<Operator>,
    pub args: Args,
    /// It has a `[]`.
    pub list: bool,
    /// The last mark is a `?`.
    pub optional: bool,
    /// Each `[]` and `?` after the name, in order.
    pub marks: Vec<(Pos, Mark)>,
}

/// What stands after the name of a type. Each mark is about all that is before it: `Int?[]` is a list with null items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// `[]`
    List,
    /// `?`
    Null,
}

#[derive(Debug)]
pub struct Member {
    /// The text of the `///` lines above the field.
    pub doc: Option<String>,
    pub pos: Pos,
    pub name: String,
    pub ty: TypeRef,
    pub attrs: Vec<Attr>,
}

#[derive(Debug)]
pub struct ModelDecl {
    /// The label of the app that declares the model; the loader sets it.
    pub app: String,
    /// Explicit `@@map` in the source, before the loader adds import-prefix maps.
    pub mapped: bool,
    pub managed_override: Option<bool>,
    pub pos: Pos,
    pub name: String,
    pub members: Vec<Member>,
    /// `@@...` attributes
    pub blocks: Vec<Attr>,
    /// `...Name` lines in source order: the name as written, at the position of the `...`.
    pub spreads: Vec<(Pos, String)>,
    /// A `view` block: a SQL view. The compiler reads its body from the sidecar file.
    pub is_view: bool,
    /// The SQL body of a view, set by the compiler from `views/<db schema>/<Name>.sql`.
    pub sql_body: Option<String>,
    /// The text of the `///` lines above the block.
    pub doc: Option<String>,
}

/// `enum Name { value @map("x") ... @@map("db_name") }`
#[derive(Debug)]
pub struct EnumDecl {
    /// The label of the app that declares the enum; the loader sets it.
    pub app: String,
    pub pos: Pos,
    pub name: String,
    /// (position, name, attributes) per value
    pub values: Vec<(Pos, String, Vec<Attr>)>,
    /// The text of the `///` lines above the enum.
    pub doc: Option<String>,
    /// The `///` text of each value, in the order of `values`.
    pub value_docs: Vec<Option<String>>,
    /// `@@...` attributes
    pub blocks: Vec<Attr>,
}

/// A member of a named union.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnionMember {
    /// The written name: `Name` or `label.Name`.
    Name(String),
    /// The value of a string literal.
    Literal(String),
}

/// As the source writes it.
impl fmt::Display for UnionMember {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UnionMember::Name(name) => f.write_str(name),
            UnionMember::Literal(text) => f.write_str(&quoted(text)),
        }
    }
}

fn is_list(marks: &[(Pos, Mark)]) -> bool {
    marks.iter().any(|(_, mark)| *mark == Mark::List)
}

fn is_optional(marks: &[(Pos, Mark)]) -> bool {
    matches!(marks.last(), Some((_, Mark::Null)))
}

/// `text` as a string of the source, with its escapes.
pub fn quoted(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\t', "\\t");
    format!("\"{escaped}\"")
}

/// `type Taggable = Post | Photo`: a named union.
#[derive(Clone, Debug)]
pub struct UnionDecl {
    /// The label of the app that declares the union; the loader sets it.
    pub app: String,
    pub pos: Pos,
    pub name: String,
    pub members: Vec<(Pos, UnionMember)>,
    /// The marks `[]` and `?` after the only member, from left to right; empty in a schema that refuses them.
    pub marks: Vec<(Pos, Mark)>,
    /// The attributes after the last member.
    pub attrs: Vec<Attr>,
    /// The text of the `///` lines above the union.
    pub doc: Option<String>,
}

/// `type UserName = Pick<User, id, name>`: a type made from another type.
#[derive(Clone, Debug)]
pub struct OperatorDecl {
    pub pos: Pos,
    pub name: String,
    pub operator: Operator,
    /// The marks after the `>`, from left to right.
    pub marks: Vec<(Pos, Mark)>,
    /// The attributes at the end of the line.
    pub attrs: Vec<Attr>,
    /// The text of the `///` lines above the type.
    pub doc: Option<String>,
}

/// `Name<Target, field, ...>`. The reader of the tree knows which names take marks and fields.
#[derive(Clone, Debug)]
pub struct Operator {
    pub pos: Pos,
    pub name: String,
    pub target: OperatorTarget,
    /// The marks after the target, from left to right.
    pub marks: Vec<(Pos, Mark)>,
    pub fields: Vec<(Pos, String)>,
}

#[derive(Clone, Debug)]
pub enum OperatorTarget {
    /// `Name` or `label.Name`.
    Name(Pos, String),
    Literal(Pos, String),
    Operator(Box<Operator>),
}

/// Refuse a type with more parts in each other than [`MAX_NESTING`]: each `Name<...>` and each mark is a level.
fn refuse_too_many_levels(operator: &Operator, marks: &[(Pos, Mark)]) -> Result<()> {
    let mut levels = marks.len();
    let mut at = operator;
    loop {
        levels += 1 + at.marks.len();
        match &at.target {
            OperatorTarget::Operator(inner) => at = inner,
            _ => return limit(levels, operator.pos, "the type"),
        }
    }
}

fn not_a_member(owner: &str, form: &str) -> String {
    format!("{owner}: `{form}` is not a member of a union")
}

fn literal_list(owner: &str, literal: &UnionMember) -> String {
    format!("{owner}: a list of a string literal needs a named type; add a line `type Name = {literal}` and write `Name` here")
}

/// The name that an error suggests for the union of `model.field`: `TagTarget` for `Tag.target`.
pub fn union_name(model: &str, field: &str) -> String {
    let mut name = model.to_owned();
    for word in field.split('_') {
        let mut letters = word.chars();
        name.extend(letters.next().map(|c| c.to_ascii_uppercase()));
        name.push_str(letters.as_str());
    }
    name
}

pub type Props = Vec<(String, Pos, Value)>;

#[derive(Debug, Default)]
pub struct ImportOptions {
    pub prefix: String,
    pub managed: Option<bool>,
}

#[derive(Debug)]
pub enum Item {
    Model(ModelDecl),
    /// `type Name { ... }`: parsed like a model.
    Type(ModelDecl),
    /// `type Name = A | B`.
    Union(UnionDecl),
    /// `type Name = Operator<Target, field>`.
    Operator(OperatorDecl),
    Enum(EnumDecl),
    Datasource { pos: Pos },
    /// `app settings { label = ... }`: the keys of the app block of an entry file (checked by the loader).
    AppSettings { pos: Pos, props: Props },
    /// `generator name { ... }`: only the `extensions` key is read.
    Generator { pos: Pos, props: Props },
    Function { pos: Pos, name: String, props: Props },
    Partition { pos: Pos, name: String, props: Props, blocks: Vec<Attr> },
    Import { pos: Pos, path: String, options: ImportOptions },
}

/// What the host declares for a set of string literals, and with it the forms of `type Name =` that the host has.
/// An error about a string literal in the place of a field type names this declaration.
/// It also says which marks the host has after the name of a type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LiteralHint {
    /// A named union: the line `type Name = "a" | "b"`. The host also has the type operators and each order of the marks `[]` and `?`.
    #[default]
    Union,
    /// An `enum`, for a schema that has no union of literals and no type operators, and only the marks `[]`, `?` and `[]?`.
    Enum,
}

/// The limit of nested levels. The parser and the readers of the tree use the stack for each level: a release build fits in 1 MB.
pub const MAX_NESTING: usize = 200;

struct Parser<'a> {
    lexer: Lexer<'a>,
    tok: Tok,
    pos: Pos,
    /// Where the current token ends.
    end: Pos,
    /// Where the last consumed token ended.
    prev_end: Pos,
    /// Inside a model: `"""` strings are refused.
    in_model: bool,
    /// The first token that starts on a later line than the token before it, or spans lines.
    first_break: Option<Pos>,
    /// Inside a `datasource` block: an object key may be followed by `=`, as the keys of the block are.
    eq_keys: bool,
    literal_hint: LiteralHint,
    /// The nested levels around the current token.
    depth: usize,
    /// The levels of the last value. A chain is deep in the tree but not in the source.
    height: usize,
}

impl<'a> Parser<'a> {
    /// A parser at the first token of `source`, which starts on `line`.
    fn new(source: &'a str, line: u32) -> Result<Self> {
        let mut lexer = Lexer { chars: source.chars().peekable(), rest: source, pos: Pos { line, col: 1, len: 0 }, doc: None };
        let (pos, tok) = lexer.next()?;
        let end = lexer.pos;
        Ok(Parser { lexer, tok, pos, end, prev_end: Pos::default(), in_model: false, first_break: None, eq_keys: false, literal_hint: LiteralHint::default(), depth: 0, height: 0 })
    }

    /// `start` with the source length up to the end of the last consumed token.
    fn extent(&self, start: Pos) -> Pos {
        let len = if self.prev_end.line == start.line { self.prev_end.col.saturating_sub(start.col) } else { 0 };
        Pos { len, ..start }
    }

    fn advance(&mut self) -> Result<(Pos, Tok)> {
        let (pos, tok) = self.lexer.next()?;
        let breaks = pos.line != self.pos.line || self.lexer.pos.line != pos.line;
        if self.first_break.is_none() && tok != Tok::Eof && breaks {
            self.first_break = Some(pos);
        }
        self.prev_end = std::mem::replace(&mut self.end, self.lexer.pos);
        let prev = std::mem::replace(&mut self.tok, tok);
        let prev_pos = std::mem::replace(&mut self.pos, pos);
        Ok((prev_pos, prev))
    }

    /// Go one level down; the caller goes up again after the level.
    fn enter(&mut self, pos: Pos, what: &str) -> Result<()> {
        self.depth += 1;
        limit(self.depth, pos, what)
    }

    /// The last value gets a level above its deepest part, which has `part` levels.
    fn grow(&mut self, part: usize, pos: Pos) -> Result<()> {
        self.height = part + 1;
        limit(self.height, pos, "the expression")
    }

    fn is(&self, p: &str) -> bool {
        matches!(&self.tok, Tok::Punct(q) if *q == p)
    }

    fn eat(&mut self, p: &str) -> Result<bool> {
        if self.is(p) {
            self.advance()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn expect(&mut self, p: &str) -> Result<Pos> {
        if self.is(p) {
            return Ok(self.advance()?.0);
        }
        err(self.pos, format!("expected `{p}`, found {}", describe(&self.tok)))
    }

    fn ident(&mut self, what: &str) -> Result<(Pos, String)> {
        match &self.tok {
            Tok::Ident(_) => match self.advance()? {
                (pos, Tok::Ident(s)) => Ok((pos, s)),
                _ => unreachable!(),
            },
            other => err(self.pos, format!("expected {what}, found {}", describe(other))),
        }
    }

    fn file(&mut self) -> Result<Vec<Item>> {
        let mut items = vec![];
        loop {
            let pos = self.pos;
            let doc = self.lexer.doc.clone();
            let keyword = match &self.tok {
                Tok::Eof => return Ok(items),
                Tok::Ident(k) => k.clone(),
                other => return err(pos, format!("expected a block (`model`, `datasource`, `function`, ...), found {}", describe(other))),
            };
            self.advance()?;
            match keyword.as_str() {
                "model" => {
                    let (_, name) = self.ident("a model name")?;
                    self.in_model = true;
                    let m = self.model(pos, name, "model")?;
                    self.in_model = false;
                    items.push(Item::Model(m));
                }
                "type" => {
                    let (_, name) = self.ident("a type name")?;
                    if self.is("=") {
                        let mut item = self.named_type(pos, name)?;
                        match &mut item {
                            Item::Union(u) => u.doc = doc,
                            Item::Operator(o) => o.doc = doc,
                            _ => {}
                        }
                        items.push(item);
                        continue;
                    }
                    self.in_model = true;
                    let mut t = self.model(pos, name, "type")?;
                    self.in_model = false;
                    t.doc = doc;
                    items.push(Item::Type(t));
                }
                "datasource" => {
                    self.ident("a datasource name")?;
                    self.eq_keys = true;
                    let props = self.props("datasource");
                    self.eq_keys = false;
                    props?;
                    items.push(Item::Datasource { pos });
                }
                "app" => {
                    let (name_pos, name) = self.ident("`settings`")?;
                    if name != "settings" {
                        return err(name_pos, format!("the app block is `app settings {{ ... }}`, not `app {name}`"));
                    }
                    let props = self.props("app settings")?;
                    items.push(Item::AppSettings { pos, props });
                }
                // Prisma's own generators (`prisma-client-js`, ...) may share the file.
                "generator" => {
                    self.ident("a generator name")?;
                    let props = self.props("generator")?;
                    items.push(Item::Generator { pos, props });
                }
                "partition" => {
                    let (_, name) = self.ident("a partition name")?;
                    self.expect("{")?;
                    let (mut props, mut blocks) = (vec![], vec![]);
                    while !self.eat("}")? {
                        if self.tok == Tok::Eof { return err(pos, "unclosed partition block"); }
                        if self.is("@@") { blocks.push(self.attr("@@")?); continue; }
                        let (p, key) = self.ident("a partition property")?;
                        self.expect("=")?;
                        let value = self.value()?;
                        if props.iter().any(|(k, _, _)| k == &key) { return err(p, "duplicate partition property"); }
                        props.push((key, p, value));
                    }
                    items.push(Item::Partition { pos, name, props, blocks });
                }
                "function" => {
                    let (_, name) = self.ident("a function name")?;
                    let props = self.props(&format!("function {name}"))?;
                    items.push(Item::Function { pos, name, props });
                }
                "import" => match self.advance()? {
                    (_, Tok::Str(path)) => {
                        let mut options = ImportOptions::default();
                        if self.is("(") {
                            let args = self.args()?;
                            if !args.positional.is_empty() || args.named.is_empty() {
                                return err(pos, "schema import takes named prefix and managed options");
                            }
                            for (name, at, value) in args.named {
                                match (name.as_str(), value) {
                                    ("prefix", Value::Str(value)) => options.prefix = value,
                                    ("managed", Value::Bool(value)) => options.managed = Some(value),
                                    ("prefix", _) => return err(at, "schema import prefix must be a string"),
                                    ("managed", _) => return err(at, "schema import managed must be true or false"),
                                    _ => return err(at, format!("unknown schema import option {name}")),
                                }
                            }
                        }
                        items.push(Item::Import { pos, path, options });
                    },
                    (p, t) => return err(p, format!("expected a file path string, found {}", describe(&t))),
                },
                "enum" => {
                    let (_, name) = self.ident("an enum name")?;
                    self.in_model = true;
                    let mut e = self.enum_block(pos, name)?;
                    self.in_model = false;
                    e.doc = doc;
                    items.push(Item::Enum(e));
                }
                "view" => {
                    let (_, name) = self.ident("a view name")?;
                    self.in_model = true;
                    let mut v = self.model(pos, name, "view")?;
                    self.in_model = false;
                    v.is_view = true;
                    items.push(Item::Model(v));
                }
                _ => {
                    return err(
                        pos,
                        format!("expected `model`, `view`, `type`, `enum`, `datasource`, `generator`, `function` or `import`, found `{keyword}`"),
                    )
                }
            }
        }
    }

    /// `{ key = value ... }`
    fn props(&mut self, what: &str) -> Result<Props> {
        self.expect("{")?;
        let mut out: Props = vec![];
        while !self.eat("}")? {
            if self.tok == Tok::Eof {
                return err(self.pos, format!("{what} is not closed with `}}`"));
            }
            let (pos, key) = self.ident("a key or `}`")?;
            self.expect("=")?;
            let v = self.value()?;
            if out.iter().any(|(k, _, _)| *k == key) {
                return err(pos, format!("{what}: {key} given twice"));
            }
            out.push((key, pos, v));
        }
        Ok(out)
    }

    /// `@name(args)`, `@db.VarChar(n)`; `marker` is `@` or `@@`.
    fn attr(&mut self, marker: &str) -> Result<Attr> {
        let pos = self.expect(marker)?;
        let (_, mut name) = self.ident("an attribute name")?;
        while self.eat(".")? {
            name = format!("{name}.{}", self.ident("a name after `.`")?.1);
        }
        let args = if self.is("(") { self.args()? } else { Args { pos, ..Default::default() } };
        Ok(Attr { pos, name, args })
    }

    /// `Name` or `label.Name`, joined with no space. `owner` starts an error message, `what` names the expected token.
    fn type_name(&mut self, owner: &str, what: &str) -> Result<(Pos, String)> {
        let (pos, name) = self.ident(what)?;
        if !self.is(".") {
            return Ok((pos, name));
        }
        let dot = self.pos;
        let spaced = format!("{owner}: write a qualified type as `label.Name`, with no space around the `.`");
        if dot.line != self.prev_end.line || dot.col != self.prev_end.col {
            return err(dot, spaced);
        }
        self.advance()?;
        if self.pos.line != self.prev_end.line || self.pos.col != self.prev_end.col {
            return err(dot, spaced);
        }
        let (_, rest) = self.ident("a name after `.`")?;
        let name = format!("{name}.{rest}");
        if self.is(".") {
            return err(self.pos, format!("{owner}: {name}.… has more than one `.`; a type is `Name` or `label.Name`"));
        }
        Ok((pos, name))
    }

    /// A name or a string literal. `owner` and `what` are as in `type_name`.
    fn member_type(&mut self, owner: &str, what: &str) -> Result<(Pos, UnionMember)> {
        if matches!(self.tok, Tok::Str(_)) {
            if let (pos, Tok::Str(text)) = self.advance()? {
                return Ok((pos, UnionMember::Literal(text)));
            }
        }
        let (pos, name) = self.type_name(owner, what)?;
        Ok((pos, UnionMember::Name(name)))
    }

    /// The part of a named union or a type operator after its name: `= Post | blog.Photo @attr` or
    /// `= Pick<Post, id>`, up to the end of the line.
    fn named_type(&mut self, pos: Pos, name: String) -> Result<Item> {
        let owner = format!("type {name}");
        let one_line = || format!("{owner}: a union must be on one line: `type {name} = Post | Photo`");
        let (mut members, mut marks) = (vec![], vec![]);
        loop {
            // The `=` or the `|` before the member.
            if self.pos.line != pos.line {
                return err(self.pos, one_line());
            }
            self.advance()?;
            if self.pos.line != pos.line && matches!(self.tok, Tok::Ident(_) | Tok::Str(_)) {
                return err(self.pos, one_line());
            }
            let (mpos, member) = self.member_type(&owner, "a member (a name or a string)")?;
            if member == UnionMember::Name("null".into()) {
                return err(mpos, format!("{owner}: `null` is not a member of a union; write `{name}?` as the type of the field"));
            }
            match member {
                UnionMember::Name(operator) if members.is_empty() && self.is("<") && self.pos.line == pos.line => {
                    self.refuse_operator(&owner, mpos, &operator, &format!("write the fields in `{owner} {{ ... }}`"))?;
                    let operator = self.operator(&owner, mpos, operator)?;
                    let form = format!("{}<...>", operator.name);
                    marks = self.marks(&owner)?;
                    refuse_too_many_levels(&operator, &marks)?;
                    if self.is("|") {
                        return err(mpos, not_a_member(&owner, &form));
                    }
                    self.refuse_null_line(&owner, &marks)?;
                    let attrs = self.line_attrs(pos)?;
                    if self.is("@") || self.prev_end.line != pos.line {
                        return err(self.pos, format!("{owner}: `{form}` must be on one line"));
                    }
                    if self.pos.line == pos.line && self.tok != Tok::Eof {
                        return err(self.pos, format!("{owner}: expected the end of the line after `{form}`, found {}", describe(&self.tok)));
                    }
                    return Ok(Item::Operator(OperatorDecl { pos, name, operator, marks, attrs, doc: None }));
                }
                member => members.push((mpos, member)),
            }
            if self.literal_hint == LiteralHint::Union && members.len() == 1 && self.pos.line == pos.line {
                marks = self.marks(&owner)?;
                self.named_list(&owner, &members[0].1, &marks)?;
            }
            if !self.is("|") {
                break;
            }
        }
        let attrs = self.line_attrs(pos)?;
        if self.is("@") || self.prev_end.line != pos.line {
            return err(self.pos, one_line());
        }
        if self.pos.line == pos.line && self.tok != Tok::Eof {
            return err(self.pos, format!("{owner}: expected `|` or the end of the line, found {}", describe(&self.tok)));
        }
        Ok(Item::Union(UnionDecl { app: String::new(), pos, name, members, marks, attrs, doc: None }))
    }

    /// The errors for the marks of a `type` line, before the token after them.
    fn named_list(&self, owner: &str, member: &UnionMember, marks: &[(Pos, Mark)]) -> Result<()> {
        let Some((first, _)) = marks.first() else { return Ok(()) };
        if self.is("|") {
            return err(*first, format!("{owner}: a member of a union has no `[]` and no `?`"));
        }
        self.refuse_null_line(owner, marks)?;
        match member {
            UnionMember::Literal(_) => err(*first, literal_list(owner, member)),
            UnionMember::Name(_) => Ok(()),
        }
    }

    fn refuse_null_line(&self, owner: &str, marks: &[(Pos, Mark)]) -> Result<()> {
        match marks.last() {
            Some((last, Mark::Null)) => err(*last, format!("{owner}: a `type` line cannot end in `?`; write `?` after the name of the type at the field")),
            _ => Ok(()),
        }
    }

    /// The attributes on the line of `start`.
    fn line_attrs(&mut self, start: Pos) -> Result<Vec<Attr>> {
        let mut attrs = vec![];
        while self.is("@") && self.pos.line == start.line {
            attrs.push(self.attr("@")?);
        }
        Ok(attrs)
    }

    /// Before the parts of `Name<...>`: a wrong part does not matter in a schema that refuses the form.
    fn refuse_operator(&self, owner: &str, pos: Pos, name: &str, instead: &str) -> Result<()> {
        if self.literal_hint == LiteralHint::Enum {
            return err(pos, format!("{owner}: a schema has no types such as `{name}<...>`; {instead}"));
        }
        Ok(())
    }

    /// The part of a type operator after its name: `<Target, field>`.
    fn operator(&mut self, owner: &str, pos: Pos, name: String) -> Result<Operator> {
        self.enter(pos, "the type")?;
        self.advance()?;
        self.operator_line(&name, owner, pos)?;
        let (target_pos, target) = self.member_type(owner, "the name of a type")?;
        self.operator_line(&name, owner, pos)?;
        let (target, literal) = match target {
            UnionMember::Name(target) if self.is("<") => (OperatorTarget::Operator(Box::new(self.operator(owner, target_pos, target)?)), None),
            UnionMember::Name(target) => (OperatorTarget::Name(target_pos, target), None),
            UnionMember::Literal(text) => (OperatorTarget::Literal(target_pos, text.clone()), Some(UnionMember::Literal(text))),
        };
        let marks = self.marks(owner)?;
        if let (Some(literal), Some((mark, _))) = (literal, marks.iter().find(|(_, mark)| *mark == Mark::List)) {
            return err(*mark, literal_list(owner, &literal));
        }
        let mut fields = vec![];
        loop {
            self.operator_line(&name, owner, pos)?;
            if self.eat(">")? {
                break;
            }
            if !self.is(",") {
                return err(self.pos, format!("{owner}: expected `,` or `>`, found {}", describe(&self.tok)));
            }
            self.advance()?;
            self.operator_line(&name, owner, pos)?;
            fields.push(self.ident("a field name")?);
        }
        self.depth -= 1;
        Ok(Operator { pos, name, target, marks, fields })
    }

    fn operator_line(&self, name: &str, owner: &str, start: Pos) -> Result<()> {
        if self.pos.line != start.line && self.tok != Tok::Eof {
            return err(self.pos, format!("{owner}: `{name}<...>` must be on one line"));
        }
        Ok(())
    }

    /// The marks after the name of a type.
    fn marks(&mut self, owner: &str) -> Result<Vec<(Pos, Mark)>> {
        let mut marks: Vec<(Pos, Mark)> = vec![];
        loop {
            let pos = self.pos;
            let mark = if self.is("[]") { Mark::List } else if self.is("?") { Mark::Null } else { break };
            let last = marks.last().map(|(_, mark)| *mark);
            if self.literal_hint == LiteralHint::Enum && matches!((last, mark), (Some(Mark::Null), _) | (Some(Mark::List), Mark::List)) {
                break;
            }
            if (last, mark) == (Some(Mark::Null), Mark::Null) {
                return err(pos, format!("{owner}: `?` stands two times at the same level; write it one time"));
            }
            if marks.len() == MAX_NESTING {
                return err(pos, format!("{owner}: a type has at most {MAX_NESTING} marks `[]` and `?`"));
            }
            self.advance()?;
            marks.push((pos, mark));
        }
        Ok(marks)
    }

    /// The error for `target Post | Photo` in a block: it shows the named union to write.
    fn inline_union(&mut self, (kind, model): (&str, &str), field: &str, first: UnionMember, mut list: bool, mut optional: bool) -> Result<String> {
        let (mut members, mut literals): (Vec<String>, Vec<String>) = (vec![], vec![]);
        let mut next = Some(first);
        while let Some(member) = next.take() {
            let literal = matches!(member, UnionMember::Literal(_));
            let member = member.to_string();
            if member == "null" {
                optional = true;
            } else if !members.contains(&member) {
                if literal { literals.push(member.clone()); }
                members.push(member);
            }
            // A token on a later line starts the next field.
            if self.eat("|")? && matches!(self.tok, Tok::Ident(_) | Tok::Str(_)) && self.pos.line == self.prev_end.line {
                next = Some(self.member_type(&format!("{model}.{field}"), "a type name")?.1);
                let marks = self.marks(&format!("{model}.{field}"))?;
                list |= is_list(&marks);
                optional |= is_optional(&marks);
            }
        }
        if members.is_empty() {
            members = vec!["Post".into(), "Photo".into()];
        }
        let name = union_name(model, field);
        let mark = if list { "[]" } else if optional { "?" } else { "" };
        if self.literal_hint == LiteralHint::Enum && !literals.is_empty() {
            return Ok(format!("{model}.{field}: a field type is one name, not a union; {}", enum_hint(&literals, kind, field, &name, mark)));
        }
        Ok(format!("{model}.{field}: a field type is one name, not a union; add the line `type {name} = {}` outside the {kind} and write `{field} {name}{mark}`", members.join(" | ")))
    }

    /// `...Name` or `...label.Name`, with nothing after it on the line.
    fn spread(&mut self, owner: &str) -> Result<(Pos, String)> {
        let pos = self.expect("...")?;
        if !matches!(self.tok, Tok::Ident(_)) || self.pos.line != pos.line || self.pos.col != self.prev_end.col {
            return err(pos, format!("{owner}: write a spread as `...Name` or `...label.Name`, with no space after the `...`"));
        }
        let (_, name) = self.type_name(owner, "a name after `...`")?;
        if self.pos.line == pos.line && !self.is("}") && self.tok != Tok::Eof {
            return err(self.pos, format!("{owner}: `...{name}` takes no arguments and no attributes; write only `...{name}` on the line"));
        }
        Ok((pos, name))
    }

    fn model(&mut self, pos: Pos, name: String, kind: &str) -> Result<ModelDecl> {
        self.expect("{")?;
        let (mut members, mut blocks, mut spreads) = (vec![], vec![], vec![]);
        let mut last_line = 0;
        loop {
            if self.eat("}")? {
                break;
            }
            if self.tok == Tok::Eof {
                return err(pos, format!("{kind} {name} is not closed with `}}`"));
            }
            let start = self.pos;
            let doc = self.lexer.doc.clone();
            if start.line == last_line {
                return err(start, format!("{kind} {name}: one field or attribute per line"));
            }
            let what = if self.is("@@") {
                blocks.push(self.attr("@@")?);
                "an attribute"
            } else if self.is("...") {
                spreads.push(self.spread(&format!("{kind} {name}"))?);
                "a spread"
            } else {
                let (mpos, mname) = self.ident("a field name, `@@`, `...` or `}`")?;
                let (tpos, tname) = self.member_type(&format!("{kind} {name}"), "a type")?;
                let literal = matches!(tname, UnionMember::Literal(_));
                let owner = format!("{name}.{mname}");
                let operator = match &tname {
                    UnionMember::Name(form) if self.is("<") && self.pos.line == start.line => {
                        self.refuse_operator(&owner, tpos, form, "write the name of a type")?;
                        Some(self.operator(&owner, tpos, form.clone())?)
                    }
                    _ => None,
                };
                let targs = if !literal && operator.is_none() && self.is("(") { self.args()? } else { Args { pos: tpos, ..Default::default() } };
                let marks = self.marks(&owner)?;
                if let Some(operator) = &operator {
                    refuse_too_many_levels(operator, &marks)?;
                    if self.is("|") {
                        return err(tpos, not_a_member(&owner, &format!("{}<...>", operator.name)));
                    }
                }
                let (list, optional) = (is_list(&marks), is_optional(&marks));
                if self.is("|") {
                    return err(tpos, self.inline_union((kind, &name), &mname, tname, list, optional)?);
                }
                if literal && list {
                    let union = union_name(&name, &mname);
                    let mark = if optional { "[]?" } else { "[]" };
                    if self.literal_hint == LiteralHint::Enum {
                        return err(tpos, format!("{name}.{mname}: a string literal is not a field type; {}", enum_hint(&[tname.to_string()], kind, &mname, &union, mark)));
                    }
                    return err(tpos, format!("{name}.{mname}: a list of a string literal needs a named type; add the line `type {union} = {tname}` outside the {kind} and write `{mname} {union}{mark}`"));
                }
                let (tname, literal) = match tname {
                    UnionMember::Name(name) => (name, None),
                    UnionMember::Literal(text) => (String::new(), Some(text)),
                };
                let ty = TypeRef { pos: tpos, name: tname, literal, operator, args: targs, list, optional, marks };
                let mut attrs = vec![];
                while self.is("@") && self.pos.line == start.line {
                    attrs.push(self.attr("@")?);
                }
                members.push(Member { doc, pos: mpos, name: mname, ty, attrs });
                "a field"
            };
            // The Prisma formatter reads line by line: a split line falls apart on format.
            if self.prev_end.line != start.line || self.is("@") {
                return err(
                    start,
                    format!("{kind} {name}: {what} must be on one line (put a long trigger body in a `function` block)"),
                );
            }
            last_line = start.line;
        }
        let mapped = blocks.iter().any(|a| a.name == "map");
        Ok(ModelDecl { app: String::new(), pos, name, members, blocks, spreads, mapped, managed_override: None, is_view: false, sql_body: None, doc: None })
    }

    fn enum_block(&mut self, pos: Pos, name: String) -> Result<EnumDecl> {
        self.expect("{")?;
        let (mut values, mut blocks, mut value_docs) = (vec![], vec![], vec![]);
        let mut last_line = 0;
        loop {
            if self.eat("}")? {
                break;
            }
            if self.tok == Tok::Eof {
                return err(pos, format!("enum {name} is not closed with `}}`"));
            }
            let start = self.pos;
            let doc = self.lexer.doc.clone();
            if start.line == last_line {
                return err(start, format!("enum {name}: one value or attribute per line"));
            }
            if self.is("...") {
                return err(start, format!("enum {name}: a spread in an enum is not supported yet"));
            }
            if self.is("@@") {
                blocks.push(self.attr("@@")?);
            } else {
                let (vpos, value) = self.ident("an enum value, `@@` or `}`")?;
                let mut attrs = vec![];
                while self.is("@") && self.pos.line == start.line {
                    attrs.push(self.attr("@")?);
                }
                values.push((vpos, value, attrs));
                value_docs.push(doc);
            }
            if self.prev_end.line != start.line || self.is("@") {
                return err(start, format!("enum {name}: a value or attribute must be on one line"));
            }
            last_line = start.line;
        }
        Ok(EnumDecl { app: String::new(), pos, name, values, blocks, doc: None, value_docs })
    }

    fn args(&mut self) -> Result<Args> {
        let pos = self.expect("(")?;
        let mut args = Args { pos, ..Default::default() };
        let mut height = 0;
        while !self.is(")") {
            self.arg(&mut args)?;
            height = height.max(self.height);
            if !self.eat(",")? {
                break;
            }
        }
        self.expect(")")?;
        self.height = height;
        Ok(args)
    }

    /// `name: value` or a value.
    fn arg(&mut self, args: &mut Args) -> Result<()> {
        let pos = self.pos;
        let key = if matches!(&self.tok, Tok::Ident(_)) && self.peek_is_colon()? {
            let (_, key) = self.ident("an argument name")?;
            self.expect(":")?;
            Some(key)
        } else if args.named.is_empty() {
            None
        } else {
            return err(pos, "positional argument after named arguments");
        };
        let start = self.pos;
        let value = self.value()?;
        let extent = self.extent(start);
        let Some(key) = key else {
            args.positional.push((extent, value));
            return Ok(());
        };
        if args.named.iter().any(|(k, _, _)| *k == key) {
            return err(pos, format!("argument {key} given twice"));
        }
        args.named.push((key, pos, value));
        args.named_values.push(extent);
        Ok(())
    }

    /// True if the token after the current identifier is `:`.
    fn peek_is_colon(&mut self) -> Result<bool> {
        let mut probe = self.lexer.clone();
        Ok(matches!(probe.next()?.1, Tok::Punct(":")))
    }

    /// `{ key: value, ... }` inside attribute arguments (storage parameters).
    fn object(&mut self) -> Result<Vec<(String, Pos, Value)>> {
        self.expect("{")?;
        let mut out: Vec<(String, Pos, Value)> = vec![];
        let mut height = 0;
        while !self.is("}") {
            let pos = self.pos;
            let key = match self.advance()? {
                (_, Tok::Ident(s) | Tok::Str(s)) => s,
                (p, t) => return err(p, format!("expected a key, found {}", describe(&t))),
            };
            if self.eq_keys && self.is("=") { self.advance()?; } else { self.expect(":")?; }
            let v = self.value()?;
            if out.iter().any(|(k, _, _)| *k == key) {
                return err(pos, format!("key {key} given twice"));
            }
            out.push((key, pos, v));
            height = height.max(self.height);
            if !self.eat(",")? {
                break;
            }
        }
        self.expect("}")?;
        self.height = height;
        Ok(out)
    }

    fn value(&mut self) -> Result<Value> {
        let line = self.pos.line;
        self.expr(0, line)
    }

    /// The operator at the current token, with its binding power.
    fn binary_op(&self) -> Option<(BinOp, u8)> {
        let Tok::Punct(p) = &self.tok else { return None };
        Some(match *p {
            "|" => (BinOp::Or, 1),
            "&" => (BinOp::And, 2),
            "==" => (BinOp::Eq, 4),
            "!=" => (BinOp::Ne, 4),
            "<" => (BinOp::Lt, 4),
            "<=" => (BinOp::Le, 4),
            ">" => (BinOp::Gt, 4),
            ">=" => (BinOp::Ge, 4),
            "+" => (BinOp::Add, 5),
            "-" => (BinOp::Sub, 5),
            "*" => (BinOp::Mul, 6),
            "/" => (BinOp::Div, 6),
            _ => return None,
        })
    }

    /// Precedence climbing. Tightest first: unary `-`, `* /`, `+ -`, comparisons, `~`, `&`, `|`.
    /// An expression stays on the line where it starts.
    fn expr(&mut self, min: u8, line: u32) -> Result<Value> {
        let start = self.pos;
        let mut lhs = if self.is("~") { self.not(line)? } else { self.operand(line)? };
        loop {
            if self.pos.line == line {
                self.reject_word_operator()?;
            }
            let Some((op, power)) = self.binary_op() else { break };
            if power < min {
                break;
            }
            lhs = self.binary((start, lhs), op, power, line)?;
        }
        Ok(lhs)
    }

    /// The operator at the current token and its right side; `left` starts at its position.
    fn binary(&mut self, left: (Pos, Value), op: BinOp, power: u8, line: u32) -> Result<Value> {
        let pos = self.pos;
        if pos.line != line {
            return err(pos, "an expression must be on one line");
        }
        let left = Box::new((self.extent(left.0), left.1));
        let height = self.height;
        self.enter(pos, "the expression")?;
        self.advance()?;
        self.same_line(line)?;
        let start = self.pos;
        let right = self.expr(power + 1, line)?;
        let right = Box::new((self.extent(start), right));
        self.depth -= 1;
        self.grow(height.max(self.height), pos)?;
        if power == 4 && self.binary_op().is_some_and(|(_, next)| next == 4) {
            return err(self.pos, "comparisons do not chain; join them with `&`");
        }
        Ok(Value::Binary(op, pos, left, right))
    }

    /// `~` and its operand.
    fn not(&mut self, line: u32) -> Result<Value> {
        let (pos, _) = self.advance()?;
        self.enter(pos, "the expression")?;
        self.same_line(line)?;
        let operand = self.pos;
        // `~` is looser than a comparison: `~a == 1` is `~(a == 1)`.
        let inner = self.expr(4, line)?;
        self.depth -= 1;
        self.grow(self.height, pos)?;
        Ok(Value::Not(pos, Box::new((self.extent(operand), inner))))
    }

    /// `and` and `or` are not operators; the error names the symbol to write.
    fn reject_word_operator(&self) -> Result<()> {
        let Tok::Ident(word) = &self.tok else { return Ok(()) };
        let symbol = match word.as_str() {
            "and" => "&",
            "or" => "|",
            _ => return Ok(()),
        };
        err(self.pos, format!("`{word}` is not an operator; use `{symbol}`"))
    }

    fn same_line(&self, line: u32) -> Result<()> {
        if self.pos.line != line {
            return err(self.pos, "an expression must be on one line");
        }
        Ok(())
    }

    /// A literal, a name or call, a list, an object, a group, or `-` and one of those; then
    /// any `.method(...)` after a call or a group.
    // Each form has its own function: the frame of a level stays small.
    fn operand(&mut self, line: u32) -> Result<Value> {
        let pos = self.pos;
        let Tok::Punct(form @ ("[" | "{" | "(" | "-")) = self.tok else {
            return match self.leaf(line)? {
                Value::Path(path, _) if self.is("(") => self.call(pos, path),
                value => Ok(value),
            };
        };
        self.enter(pos, "the expression")?;
        let value = match form {
            "[" => self.list(),
            "{" => self.object().map(Value::Object),
            "(" => self.group(line),
            _ => self.negated(pos, line),
        }?;
        self.depth -= 1;
        if form == "(" {
            return self.methods(pos, value);
        }
        self.grow(self.height, pos)?;
        Ok(value)
    }

    fn list(&mut self) -> Result<Value> {
        let mut items = vec![];
        let mut height = 0;
        self.advance()?;
        while !self.is("]") {
            let p = self.pos;
            let item = self.value()?;
            items.push((self.extent(p), item));
            height = height.max(self.height);
            if !self.eat(",")? {
                break;
            }
        }
        self.expect("]")?;
        self.height = height;
        Ok(Value::List(items))
    }

    fn group(&mut self, line: u32) -> Result<Value> {
        self.advance()?;
        self.same_line(line)?;
        let inner = self.expr(0, line)?;
        self.same_line(line)?;
        self.expect(")")?;
        Ok(inner)
    }

    fn negated(&mut self, pos: Pos, line: u32) -> Result<Value> {
        self.advance()?;
        self.same_line(line)?;
        let operand_start = self.pos;
        let operand = self.operand(line)?;
        let operand_pos = self.extent(operand_start);
        match operand {
            v @ Value::Path(..) => Ok(Value::Desc(Box::new((operand_pos, v)))),
            Value::Num(n) if !n.starts_with('-') => Ok(Value::Num(format!("-{n}"))),
            v @ (Value::Num(_) | Value::Method(..) | Value::Binary(..) | Value::Not(..) | Value::Neg(..) | Value::Desc(_)) => {
                Ok(Value::Neg(pos, Box::new((operand_pos, v))))
            }
            _ => err(pos, "`-` goes before a field name, e.g. -created_at"),
        }
    }

    /// A literal or a name.
    fn leaf(&mut self, line: u32) -> Result<Value> {
        let pos = self.pos;
        self.height = 0;
        if self.eat("[]")? {
            return Ok(Value::List(vec![]));
        }
        if let Tok::Ident(word) = &self.tok {
            if word == "not" && self.pos.line == line && self.operand_follows()? {
                return err(pos, "`not` is not an operator; use `~`");
            }
        }
        match self.advance()? {
            (_, Tok::Str(s)) => Ok(Value::Str(s)),
            (p, Tok::Text(_)) if self.in_model => {
                err(p, "\"\"\" strings only go in top-level blocks; put the SQL in a `function` block or use \"...\"")
            }
            (_, Tok::Text(s)) => Ok(Value::Str(s)),
            (_, Tok::Num(n)) => Ok(Value::Num(n)),
            (_, Tok::Ident(s)) if s == "true" => Ok(Value::Bool(true)),
            (_, Tok::Ident(s)) if s == "false" => Ok(Value::Bool(false)),
            (_, Tok::Ident(s)) => {
                let mut path = Path { positions: vec![self.extent(pos)], names: vec![s] };
                while self.eat(".")? {
                    let (at, name) = self.ident("a name after `.`")?;
                    path.positions.push(self.extent(at));
                    path.names.push(name);
                }
                Ok(Value::Path(path, None))
            }
            (_, t) => err(pos, format!("expected a value, found {}", describe(&t))),
        }
    }

    /// The arguments of a call, and the methods after it.
    fn call(&mut self, pos: Pos, path: Path) -> Result<Value> {
        self.enter(pos, "the expression")?;
        let args = self.args()?;
        self.depth -= 1;
        self.grow(self.height, pos)?;
        self.methods(pos, Value::Path(path, Some(args)))
    }

    /// True if the token after the current identifier starts an operand.
    fn operand_follows(&mut self) -> Result<bool> {
        let mut probe = self.lexer.clone();
        Ok(matches!(probe.next()?.1, Tok::Ident(_) | Tok::Num(_) | Tok::Str(_) | Tok::Punct("(" | "~")))
    }

    /// `.name(args)` after a call or a group.
    fn methods(&mut self, pos: Pos, mut receiver: Value) -> Result<Value> {
        while self.is(".") {
            let receiver_pair = (self.extent(pos), receiver);
            self.advance()?;
            let (name_pos, name) = self.ident("a method name after `.`")?;
            let name_pos = self.extent(name_pos);
            let height = self.height;
            self.enter(name_pos, "the expression")?;
            let args = self.args()?;
            self.depth -= 1;
            self.grow(height.max(self.height), name_pos)?;
            receiver = Value::Method(Box::new(receiver_pair), name, name_pos, args);
        }
        Ok(receiver)
    }
}

fn limit(levels: usize, pos: Pos, what: &str) -> Result<()> {
    if levels > MAX_NESTING {
        return err(pos, format!("{what} has more than {MAX_NESTING} nested levels"));
    }
    Ok(())
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Ident(s) => format!("`{s}`"),
        Tok::Str(_) => "a string".into(),
        Tok::Text(_) => "a `\"\"\"` string".into(),
        Tok::Num(n) => format!("number {n}"),
        Tok::Punct(p) => format!("`{p}`"),
        Tok::Eof => "end of file".into(),
    }
}

pub fn parse(source: &str) -> Result<Vec<Item>> {
    parse_at(source, 1)
}

/// Parses one expression: the whole of `text` (line 1, column 1) and nothing else.
pub fn parse_expression(text: &str) -> Result<(Pos, Value)> {
    let mut p = Parser::new(text, 1)?;
    let start = p.pos;
    let value = match p.value() {
        Ok(v) => v,
        // A line break outranks a failure that comes after it.
        Err(e) => {
            return match p.first_break {
                Some(b) if (b.line, b.col) <= (e.pos.line, e.pos.col) => err(b, "an expression must be on one line"),
                _ => Err(e),
            }
        }
    };
    if p.tok != Tok::Eof {
        p.reject_word_operator()?;
        return err(p.pos, format!("unexpected {} after the expression", describe(&p.tok)));
    }
    let broken = p.first_break.or((p.prev_end.line != start.line).then_some(start));
    if let Some(at) = broken {
        return err(at, "an expression must be on one line");
    }
    Ok((p.extent(start), value))
}

/// Start each imported file in a distinct source-map line range.
pub fn parse_at(source: &str, line: u32) -> Result<Vec<Item>> {
    parse_with(source, line, LiteralHint::default())
}

/// [`parse_at`] with the declaration that an error about a string literal suggests.
pub fn parse_with(source: &str, line: u32, literal_hint: LiteralHint) -> Result<Vec<Item>> {
    Parser { literal_hint, ..Parser::new(source, line)? }.file()
}

/// How to declare `values` as the enum `name` and use it in `field`.
fn enum_hint(values: &[String], kind: &str, field: &str, name: &str, mark: &str) -> String {
    let what = if values.len() == 1 { "this value" } else { "these values" };
    format!("declare an enum with {what} outside the {kind}, for example `enum {name}` with {}, and write `{field} {name}{mark}`", values.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_named_unions_on_one_line() {
        let items = parse("type One = Post\ntype Taggable = Post | blog.Photo // note\nmodel Post {\n id Int @id\n}").unwrap();
        let unions: Vec<_> = items.iter().filter_map(|i| match i {
            Item::Union(u) => Some((u.name.as_str(), u.members.iter().map(|(_, m)| m.to_string()).collect::<Vec<_>>())),
            _ => None,
        }).collect();
        assert_eq!(unions, [("One", vec!["Post".to_owned()]), ("Taggable", vec!["Post".into(), "blog.Photo".into()])]);
        assert_eq!(items.len(), 3);
        for (source, line, message) in [
            ("type A = Post |\n Photo", 2, "one line"),
            ("type A = Post\n | Photo", 2, "one line"),
            ("type A\n = Post", 2, "one line"),
            ("type A = Post |", 1, "expected a member (a name or a string)"),
            ("type A = \"a\" |\n \"b\"", 2, "one line"),
            ("type A = Post\n @x", 2, "one line"),
            ("type A = Post @x(\n1)", 2, "one line"),
            ("type A = Post @x | Photo", 1, "expected `|` or the end of the line, found `|`"),
            ("type A = \"\"\"a\"\"\"", 1, "found a `\"\"\"` string"),
            ("type A = Post Photo", 1, "expected `|` or the end of the line"),
            ("type A = Post | null", 1, "`A?`"),
            ("type A = Post | blog. Photo", 1, "no space around the `.`"),
            ("type A = Post | Json[]", 1, "expected `|` or the end of the line"),
        ] {
            let e = parse(source).unwrap_err();
            assert!(e.pos.line == line && e.msg.contains(message), "{source}: {} {}", e.pos, e.msg);
        }
    }

    #[test]
    fn keeps_a_string_literal_apart_from_a_name() {
        let items = parse("type Cat {\n kind \"Cat\"\n mood \"calm\"? @x\n self Cat\n}\ntype S = \"Cat\" | Cat @y(kind) @z // note\ngenerator g {\n}").unwrap();
        let Item::Type(t) = &items[0] else { panic!() };
        let types: Vec<_> = t.members.iter().map(|m| (m.ty.name.as_str(), m.ty.literal.as_deref(), m.ty.optional)).collect();
        assert_eq!(types, [("", Some("Cat"), false), ("", Some("calm"), true), ("Cat", None, false)]);
        assert_eq!((t.members[0].ty.pos.line, t.members[0].ty.pos.col, t.members[1].attrs.len()), (2, 7, 1));
        let Item::Union(u) = &items[1] else { panic!() };
        let members: Vec<_> = u.members.iter().map(|(p, m)| (p.col, m.clone())).collect();
        assert_eq!(members, [(10, UnionMember::Literal("Cat".into())), (18, UnionMember::Name("Cat".into()))]);
        assert_eq!(u.attrs.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["y", "z"]);
        assert!(matches!(items[2], Item::Generator { pos: Pos { line: 7, .. }, .. }));
    }

    #[test]
    fn reads_the_marks_of_a_type_from_left_to_right() {
        let marks = |field: &str| {
            let items = parse(&format!("type T {{\n a {field}\n}}")).map_err(|e| format!("{}: {}", e.pos, e.msg))?;
            let Item::Type(t) = &items[0] else { panic!() };
            let ty = &t.members[0].ty;
            Ok::<_, String>((ty.marks.iter().map(|(p, m)| (p.col, *m)).collect::<Vec<_>>(), ty.list, ty.optional))
        };
        use Mark::{List, Null};
        assert_eq!(marks("Int").unwrap(), (vec![], false, false));
        assert_eq!(marks("Int?[]").unwrap(), (vec![(7, Null), (8, List)], true, false));
        assert_eq!(marks("Int[]?").unwrap(), (vec![(7, List), (9, Null)], true, true));
        assert_eq!(marks("Int[][]?[] @x").unwrap().0, [(7, List), (9, List), (11, Null), (12, List)]);
        assert!(marks(&format!("Int{}", "[]".repeat(MAX_NESTING))).is_ok());
        assert!(marks(&format!("Int{}", "[]".repeat(MAX_NESTING + 1))).unwrap_err().contains("at most 200 marks"));
        for field in ["Int??", "Int[]??", "Int??[]"] {
            assert!(marks(field).unwrap_err().ends_with("T.a: `?` stands two times at the same level; write it one time"), "{field}");
        }
    }

    #[test]
    fn reads_the_marks_of_a_type_line() {
        let line = |source: &str| {
            let items = parse(source).map_err(|e| format!("{}: {}", e.pos, e.msg))?;
            let Item::Union(u) = &items[0] else { panic!() };
            Ok::<_, String>((u.members[0].1.to_string(), u.marks.iter().map(|(_, m)| *m).collect::<Vec<_>>(), u.attrs.len()))
        };
        use Mark::{List, Null};
        assert_eq!(line("type A = String @trim @length(max: 2)").unwrap(), ("String".into(), vec![], 2));
        assert_eq!(line("type A = shop.Tag?[][] @length(max: 2)\ntype B = A").unwrap(), ("shop.Tag".into(), vec![Null, List, List], 1));
        for (source, col, msg) in [
            ("type A = Int?", 13, "type A: a `type` line cannot end in `?`; write `?` after the name of the type at the field"),
            ("type A = Int[]? @x", 15, "type A: a `type` line cannot end in `?`; write `?` after the name of the type at the field"),
            ("type A = \"a\"[]", 13, "type A: a list of a string literal needs a named type; add a line `type Name = \"a\"` and write `Name` here"),
            ("type A = Post[] | Photo", 14, "type A: a member of a union has no `[]` and no `?`"),
            ("type A = Int??[]", 14, "type A: `?` stands two times at the same level; write it one time"),
            ("type A = Post | Photo[]", 22, "type A: expected `|` or the end of the line, found `[]`"),
        ] {
            assert_eq!(line(source).unwrap_err(), format!("1:{col}: {msg}"), "{source}");
        }
        for source in ["type A = Int[\n]", "type A = Int\n[]"] {
            assert!(line(source).is_err(), "{source}");
        }
    }

    #[test]
    fn a_schema_with_no_type_operators_has_the_marks_of_prisma_only() {
        let error = |source: &str| parse_with(source, 1, LiteralHint::Enum).map(|_| ()).map_err(|e| format!("{}:{}: {}", e.pos.line, e.pos.col, e.msg)).unwrap_err();
        assert_eq!(error("type T = String[]"), "1:16: type T: expected `|` or the end of the line, found `[]`");
        assert_eq!(error("type T = String?"), "1:16: type T: expected `|` or the end of the line, found `?`");
        for (field, col) in [("Int?[]", 8), ("Int[][]", 9), ("Int??", 8), ("Int[]?[]", 10)] {
            assert_eq!(error(&format!("type T {{\n a {field}\n}}")), format!("2:{col}: type T: one field or attribute per line"), "{field}");
        }
        assert!(parse_with("type T {\n a Int[]?\n b Int?\n c Int[]\n}", 1, LiteralHint::Enum).is_ok());
    }

    #[test]
    fn a_list_of_a_literal_shows_the_named_type() {
        for (field, mark) in [("tags \"a\"[]", "[]"), ("tags \"a\"[]?", "[]?")] {
            let e = parse(&format!("type Post {{\n {field}\n}}")).unwrap_err();
            assert_eq!((e.pos.line, e.pos.col), (2, 7));
            assert_eq!(e.msg, format!("Post.tags: a list of a string literal needs a named type; add the line `type PostTags = \"a\"` outside the type and write `tags PostTags{mark}`"));
        }
        let e = parse("type Post {\n tag \"a\"(1)\n}").unwrap_err();
        assert_eq!((e.pos.line, e.pos.col), (2, 9));
    }

    #[test]
    fn parses_spreads_with_their_positions() {
        let items = parse("model User {\n  ...Timestamped // note\n  id Int @id\n  ...common.Audited\n}\ntype T {\n  ...Base\n}\nview V {\n  ...Base }").unwrap();
        let Item::Model(m) = &items[0] else { panic!() };
        let spreads: Vec<_> = m.spreads.iter().map(|(p, n)| (p.line, p.col, n.as_str())).collect();
        assert_eq!(spreads, [(2, 3, "Timestamped"), (4, 3, "common.Audited")]);
        assert_eq!((m.members.len(), m.blocks.len()), (1, 0));
        let Item::Type(t) = &items[1] else { panic!() };
        assert_eq!(t.spreads.len(), 1);
        let Item::Model(v) = &items[2] else { panic!() };
        assert_eq!((v.is_view, v.spreads.len()), (true, 1));
    }

    #[test]
    fn rejects_a_malformed_spread() {
        for (line, col, message) in [
            ("... Base", 3, "with no space after the `...`"),
            ("...", 3, "with no space after the `...`"),
            ("...\"Base\"", 3, "with no space after the `...`"),
            ("...Base(1)", 10, "`...Base` takes no arguments and no attributes"),
            ("...Base @id", 11, "takes no arguments and no attributes"),
            ("...Base id Int", 11, "takes no arguments and no attributes"),
            ("...a.Base @@map(\"x\")", 13, "`...a.Base` takes no arguments"),
            ("...a .Base", 8, "with no space around the `.`"),
            ("...a.b.Base", 9, "more than one `.`"),
            ("id Int ...Base", 10, "one field or attribute per line"),
        ] {
            let e = parse(&format!("model A {{\n  {line}\n}}")).unwrap_err();
            assert_eq!((e.pos.line, e.pos.col), (2, col), "{line}: {}", e.msg);
            assert!(e.msg.contains(message), "{line}: {}", e.msg);
        }
        let e = parse("model A {\n  ...Base\n    @id\n}").unwrap_err();
        assert!(e.msg.contains("a spread must be on one line"), "{}", e.msg);
        let e = parse("enum E {\n  ...Base\n}").unwrap_err();
        assert_eq!((e.pos.line, e.pos.col), (2, 3));
        assert!(e.msg.contains("a spread in an enum is not supported yet"), "{}", e.msg);
    }

    #[test]
    fn a_union_as_a_field_type_shows_the_type_line() {
        for (field, name, optional) in [
            ("target Post | blog.Photo", "TagTarget = Post | blog.Photo", "`target TagTarget`"),
            ("target Post | blog.Photo? @x.y", "TagTarget = Post | blog.Photo", "`target TagTarget?`"),
            ("target_ref Post | null", "TagTargetRef = Post", "`target_ref TagTargetRef?`"),
            ("target null | Post", "TagTarget = Post", "`target TagTarget?`"),
            ("target Post | Post", "TagTarget = Post", "`target TagTarget`"),
            ("target Post[] | blog.Photo[] | Video[]", "TagTarget = Post | blog.Photo | Video", "`target TagTarget[]`"),
            ("target Post | \"b\"", "TagTarget = Post | \"b\"", "`target TagTarget`"),
            ("target \"a\" | \"b\" | \"a\"?", "TagTarget = \"a\" | \"b\"", "`target TagTarget?`"),
            (r#"target "a\"b" | "c\\d\n""#, r#"TagTarget = "a\"b" | "c\\d\n""#, "`target TagTarget`"),
            ("target \"Post\" | Post", "TagTarget = \"Post\" | Post", "`target TagTarget`"),
            ("target Post |", "TagTarget = Post", "`target TagTarget`"),
        ] {
            let e = parse(&format!("model Tag {{\n id Int @id\n {field}\n}}")).unwrap_err();
            assert!(e.pos.line == 3 && e.msg.contains(&format!("`type {name}`")) && e.msg.contains(optional), "{}", e.msg);
        }
    }

    #[test]
    fn a_union_as_a_field_type_names_the_kind_that_it_stands_in() {
        for (kind, hint, literal) in [
            ("model", LiteralHint::Union, "add the line `type TagKind = \"a\" | \"b\"` outside the model and write `kind TagKind?`"),
            ("type", LiteralHint::Union, "add the line `type TagKind = \"a\" | \"b\"` outside the type and write `kind TagKind?`"),
            ("view", LiteralHint::Union, "add the line `type TagKind = \"a\" | \"b\"` outside the view and write `kind TagKind?`"),
            ("model", LiteralHint::Enum, "declare an enum with these values outside the model, for example `enum TagKind` with \"a\", \"b\", and write `kind TagKind?`"),
            ("type", LiteralHint::Enum, "declare an enum with these values outside the type, for example `enum TagKind` with \"a\", \"b\", and write `kind TagKind?`"),
            ("view", LiteralHint::Enum, "declare an enum with these values outside the view, for example `enum TagKind` with \"a\", \"b\", and write `kind TagKind?`"),
        ] {
            let fails = |field: &str| parse_with(&format!("{kind} Tag {{\n {field}\n}}"), 1, hint).unwrap_err().msg;
            assert_eq!(fails("kind \"a\" | \"b\"?"), format!("Tag.kind: a field type is one name, not a union; {literal}"));
            // a union of names is a `type` line with each hint
            assert_eq!(fails("kind Post | Photo"), format!("Tag.kind: a field type is one name, not a union; add the line `type TagKind = Post | Photo` outside the {kind} and write `kind TagKind`"));
        }
    }

    #[test]
    fn the_enum_hint_lists_the_string_values_once() {
        for (field, message) in [
            ("tags \"a\"[]", "Post.tags: a string literal is not a field type; declare an enum with this value outside the type, for example `enum PostTags` with \"a\", and write `tags PostTags[]`"),
            ("tags \"a\"[]?", "write `tags PostTags[]?`"),
            ("tags \"a\" | \"b\" | \"a\" | null", "with \"a\", \"b\", and write `tags PostTags?`"),
            ("tags User | \"b\"", "an enum with this value outside the type, for example `enum PostTags` with \"b\", and write `tags PostTags`"),
        ] {
            let e = parse_with(&format!("type Post {{\n {field}\n}}"), 4, LiteralHint::Enum).unwrap_err();
            assert_eq!((e.pos.line, e.pos.col), (5, 7));
            assert!(e.msg.contains(message), "{field}: {}", e.msg);
        }
    }

    #[test]
    fn parses_models_and_values() {
        let items = parse(
            r#"
            // a comment
            datasource db {
              provider   = "postgresql"
              extensions = [pg_trgm, uuid_ossp(map: "uuid-ossp")]
            }

            generator client {
              provider = "prisma-client-js"
            }

            model User {
              id    BigInt  @id @default(autoincrement())
              email String? @unique @db.VarChar(254)
              posts Post[]

              @@index([email(sort: Desc), sql("lower(email)")], where: raw("id > 0"), with: { m: 16 })
              @@map("users")
            }

            function f {
            returns = trigger
            body    = """
              BEGIN
                RETURN NEW;
              END;
            """
            }

            import "x.toml"
            "#,
        )
        .unwrap();
        assert_eq!(items.len(), 5);
        assert!(matches!(&items[0], Item::Datasource { .. }));
        assert!(matches!(&items[1], Item::Generator { .. }));
        let Item::Model(m) = &items[2] else { panic!() };
        assert_eq!(m.members[1].ty.name, "String");
        assert!(m.members[1].ty.optional && !m.members[1].ty.list);
        assert_eq!(m.members[1].attrs[1].name, "db.VarChar");
        assert!(m.members[2].ty.list);
        assert_eq!(m.blocks[0].name, "index");
        assert_eq!(m.blocks[0].args.named.len(), 2);
        assert_eq!(m.blocks[1].name, "map");
        let Item::Function { props, .. } = &items[3] else { panic!() };
        assert_eq!(props[1].2, Value::Str("BEGIN\n  RETURN NEW;\nEND;".into()));
    }

    #[test]
    fn reports_positions() {
        let e = parse("model User {\n  id: BigInt\n}").unwrap_err();
        assert_eq!((e.pos.line, e.pos.col), (2, 5));
        assert!(e.msg.contains("expected a type"), "{}", e.msg);
        let e = parse("model X {\n  a String @default(\"oops)\n}").unwrap_err();
        assert!(e.msg.contains("unterminated"));
    }

    #[test]
    fn enforces_the_formatter_rules() {
        // one attribute per line
        let e = parse("model A {\n  id Int @id\n  @@trigger(t, when: after, operation: [insert],\n    func: f)\n}").unwrap_err();
        assert_eq!(e.pos.line, 3);
        assert!(e.msg.contains("must be on one line"), "{}", e.msg);
        let e = parse("model A {\n  id Int\n    @id\n}").unwrap_err();
        assert!(e.msg.contains("a field must be on one line"), "{}", e.msg);
        let e = parse("model A {\n  id Int @id  b Int\n}").unwrap_err();
        assert!(e.msg.contains("one field or attribute per line"), "{}", e.msg);
        // """ only in top-level blocks
        let e = parse("model A {\n  id Int @id\n  @@trigger(t, when: before, operation: [update], func: \"\"\"BEGIN RETURN NEW; END;\"\"\")\n}")
            .unwrap_err();
        assert!(e.msg.contains("only go in top-level blocks"), "{}", e.msg);
        assert!(parse("function f {\nbody = \"\"\"\nBEGIN RETURN NEW; END;\n\"\"\"\n}").is_ok());
    }

    fn operator(source: &str) -> OperatorDecl {
        match parse(source).unwrap().pop() {
            Some(Item::Operator(o)) => o,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_type_operator_keeps_the_position_of_each_part() {
        let o = operator("type UserPatch = Partial<Omit<app.User, id, createdAt>> // text\n");
        assert_eq!((o.pos.col, o.name.as_str()), (1, "UserPatch"));
        assert_eq!((o.operator.pos.col, o.operator.name.as_str(), o.operator.fields.len()), (18, "Partial", 0));
        let OperatorTarget::Operator(omit) = &o.operator.target else { panic!("{o:?}") };
        assert_eq!((omit.pos.col, omit.name.as_str()), (26, "Omit"));
        assert!(matches!(&omit.target, OperatorTarget::Name(pos, name) if pos.col == 31 && name == "app.User"), "{omit:?}");
        let fields: Vec<_> = omit.fields.iter().map(|(pos, name)| (pos.col, name.as_str())).collect();
        assert_eq!(fields, [(41, "id"), (45, "createdAt")]);
        assert_eq!(parse("type A = Pick<B, c>\ntype B {\n  c Int\n}").unwrap().len(), 2);
    }

    #[test]
    fn a_type_operator_reports_what_is_wrong() {
        for (source, at, msg) in [
            ("type A = Omit<\n  B, c>", "2:3", "type A: `Omit<...>` must be on one line"),
            ("type A = Omit<B,\n  c>", "2:3", "type A: `Omit<...>` must be on one line"),
            ("type A = Omit<B, c\n>", "2:1", "type A: `Omit<...>` must be on one line"),
            ("type A = Omit<B c>", "1:17", "type A: expected `,` or `>`, found `c`"),
            ("type A = Omit<B, c", "1:19", "type A: expected `,` or `>`, found end of file"),
            ("type A = Omit<B, >", "1:18", "expected a field name, found `>`"),
            ("type A = Omit<, c>", "1:15", "expected the name of a type, found `,`"),
            ("type A = Map<\"b\"[]>", "1:17", "type A: a list of a string literal needs a named type; add a line `type Name = \"b\"` and write `Name` here"),
            ("type A = Map<B>?", "1:16", "type A: a `type` line cannot end in `?`; write `?` after the name of the type at the field"),
            ("type A = Map<B>[] c", "1:19", "type A: expected the end of the line after `Map<...>`, found `c`"),
            ("type A = Map<B>\n  @x", "2:3", "type A: `Map<...>` must be on one line"),
            ("type A = Partial<B> | C", "1:10", "type A: `Partial<...>` is not a member of a union"),
            ("type A = C | Partial<B>", "1:21", "type A: expected `|` or the end of the line, found `<`"),
        ] {
            let e = parse(source).unwrap_err();
            assert_eq!((format!("{}:{}", e.pos.line, e.pos.col).as_str(), e.msg.as_str()), (at, msg), "{source}");
        }
        for (field, at, msg) in [
            ("b Map<B", "3:1", "A.b: `Map<...>` must be on one line"),
            ("b Map<B>(1)", "2:11", "type A: one field or attribute per line"),
            ("b Map<B> | C", "2:5", "A.b: `Map<...>` is not a member of a union"),
        ] {
            let e = parse(&format!("type A {{\n  {field}\n}}")).unwrap_err();
            assert_eq!((format!("{}:{}", e.pos.line, e.pos.col).as_str(), e.msg.as_str()), (at, msg), "{field}");
        }
        for (source, msg) in [
            ("type A = Map<B>", "1:10: type A: a schema has no types such as `Map<...>`; write the fields in `type A { ... }`"),
            ("type A {\n  b Map<, >\n}", "2:5: A.b: a schema has no types such as `Map<...>`; write the name of a type"),
        ] {
            let e = parse_with(source, 1, LiteralHint::Enum).unwrap_err();
            assert_eq!(format!("{}:{}: {}", e.pos.line, e.pos.col, e.msg), msg);
        }
    }

    #[test]
    fn a_form_with_a_target_stands_on_a_field_and_takes_marks() {
        let items = parse("type A {\n  b Map<Map<Int?>[]>[]? @length(max: 2)\n  c std.Map<\"x\">\n}\ntype B = Map<Int>[] @length(max: 2)").unwrap();
        let Item::Type(a) = &items[0] else { panic!("{items:?}") };
        let marks = |marks: &[(Pos, Mark)]| marks.iter().map(|(_, mark)| *mark).collect::<Vec<_>>();
        let ty = &a.members[0].ty;
        assert_eq!((ty.name.as_str(), marks(&ty.marks), a.members[0].attrs.len()), ("Map", vec![Mark::List, Mark::Null], 1));
        let outer = ty.operator.as_ref().unwrap();
        assert_eq!(marks(&outer.marks), [Mark::List]);
        let OperatorTarget::Operator(inner) = &outer.target else { panic!("{outer:?}") };
        assert_eq!((inner.pos.col, marks(&inner.marks)), (9, vec![Mark::Null]));
        assert!(matches!(&a.members[1].ty.operator.as_ref().unwrap().target, OperatorTarget::Literal(_, text) if text == "x"));
        let Item::Operator(b) = &items[1] else { panic!("{items:?}") };
        assert_eq!((marks(&b.marks), b.attrs.len()), (vec![Mark::List], 1));
        let deep = |marks: usize| parse(&format!("type A = Map<Map<Int{}>>", "[]".repeat(marks)));
        assert!(deep(MAX_NESTING - 2).is_ok());
        assert_eq!(deep(MAX_NESTING - 1).unwrap_err().pos.col, 10);
    }

    /// `levels` nested copies of `open` and `close` around `inner`.
    fn nested(open: &str, inner: &str, close: &str, levels: usize) -> String {
        format!("{}{inner}{}", open.repeat(levels), close.repeat(levels))
    }

    #[test]
    fn an_expression_has_a_limit_of_nested_levels() {
        on_half_of_a_stack(expression_levels);
    }

    /// A thread has a stack of 2 MB, and the caller of the parser can have used a part of it. The frames of a debug build are larger.
    fn on_half_of_a_stack(run: fn()) {
        std::thread::Builder::new().stack_size(if cfg!(debug_assertions) { 8 << 20 } else { 1 << 20 }).spawn(run).unwrap().join().unwrap();
    }

    fn expression_levels() {
        let message = format!("the expression has more than {MAX_NESTING} nested levels");
        // The most copies that fit: a copy can have more than one level.
        for (open, inner, close, most) in [
            ("(", "a", ")", MAX_NESTING), ("[", "a", "]", MAX_NESTING), ("{k: ", "a", "}", MAX_NESTING), ("{k: [", "a", "]}", MAX_NESTING / 2), ("f(", "a", ")", MAX_NESTING), ("f(k: ", "a", ")", MAX_NESTING),
            ("f().g(", "a", ")", MAX_NESTING - 1), ("~", "a", "", MAX_NESTING), ("- ", "1", "", MAX_NESTING), ("~(", "a", ")", MAX_NESTING / 2), ("1 + (", "a", ")", MAX_NESTING / 2), ("(", "a", " + 1)", MAX_NESTING - 1),
            ("a | b & c == d + e * -(", "a", ")", MAX_NESTING / 7), ("", "a", " + a", MAX_NESTING), ("", "f()", ".g()", MAX_NESTING - 1),
        ] {
            let each = [open, close].concat();
            let text = nested(open, inner, close, most);
            assert!(parse_expression(&text).is_ok(), "{each}: {:?}", parse_expression(&text).err());
            for levels in [most + 1, 100_000] {
                let e = parse_expression(&nested(open, inner, close, levels)).unwrap_err();
                assert_eq!((e.pos.line, e.msg.as_str()), (1, message.as_str()), "{each}");
            }
        }
        // A chain in each group: few levels in the source, many in the tree.
        let chain = format!("{})", " + a".repeat(MAX_NESTING * 4 / 5));
        let e = parse_expression(&nested("(", "a", &chain, MAX_NESTING * 3 / 5)).unwrap_err();
        assert_eq!(e.msg, message);
        // A long list is not deep.
        assert!(parse_expression(&format!("[{}]", vec!["-(a + 1)"; 5_000].join(", "))).is_ok());
        // An error gives the position of the first level that is too deep.
        let e = parse_expression(&"~".repeat(2_000)).unwrap_err();
        assert_eq!(e.pos.col as usize, MAX_NESTING + 1);
    }

    #[test]
    fn a_type_operator_has_a_limit_of_nested_levels() {
        on_half_of_a_stack(operator_levels);
    }

    fn operator_levels() {
        assert!(parse(&format!("type A = {}", nested("Partial<", "B", ">", MAX_NESTING))).is_ok());
        let e = parse(&format!("type A = {}", nested("Partial<", "B", ">", 100_000))).unwrap_err();
        assert_eq!((e.pos.col as usize, e.msg.as_str()), (10 + MAX_NESTING * 8, format!("the type has more than {MAX_NESTING} nested levels").as_str()));
    }

    /// The doc of each declaration, field and value, in source order.
    fn docs(source: &str) -> Vec<Option<String>> {
        parse(source).unwrap().into_iter().flat_map(|item| match item {
            Item::Type(t) => std::iter::once(t.doc).chain(t.members.into_iter().map(|m| m.doc)).collect(),
            Item::Enum(e) => std::iter::once(e.doc).chain(e.value_docs).collect(),
            Item::Union(u) => vec![u.doc],
            Item::Operator(o) => vec![o.doc],
            _ => vec![],
        }).collect()
    }

    fn some(text: &str) -> Option<String> {
        Some(text.into())
    }

    #[test]
    fn the_doc_lines_above_a_target_are_its_text() {
        let found = docs("/// A user\n///  of the app\r\n///\n/// end\ntype User {\n  /// The key\n  id Int\n}\n/// Who\nenum Role {\n  /// All\n  admin\n  guest\n}\n/// Either\ntype Pet = Cat | Dog\n  /// Some\ntype Name = Pick<User, id>\n");
        let expected = [some("A user\n of the app\n\nend"), some("The key"), some("Who"), some("All"), None, some("Either"), some("Some")];
        assert_eq!(found, expected);
    }

    #[test]
    fn a_doc_must_be_directly_above_its_target() {
        let cases = [
            "/// a\n\ntype A {\n}",
            "/// a\n  \r\ntype A {\n}",
            "/// a\n// private\ntype A {\n}",
            "//// a line of slashes\ntype A {\n}",
            "// a\ntype A {\n}",
            "///\ntype A {\n}",
        ];
        for source in cases {
            assert_eq!(docs(source), [None], "{source:?}");
        }
        // After code on the same line it is a plain comment.
        assert_eq!(docs("type A { /// open\n  x Int /// x\n  y Int\n}"), [None, None, None]);
        // Where there is no target, it has no effect.
        assert_eq!(docs("type A {\n  /// block\n  @@extra(forbid)\n  x Int\n  /// end\n}\n/// file end\n"), [None, None]);
        // A later line starts a new text.
        assert_eq!(docs("/// old\n\n/// new\ntype A {\n}"), [some("new")]);
    }
}
