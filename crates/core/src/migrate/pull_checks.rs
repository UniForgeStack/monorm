//! Reads the text of a check constraint for `pull --unmanaged`: which columns it names, and
//! whether it only limits one column to a fixed list of values (an enum).
//!
//! The text is the database's own: PostgreSQL deparses it (`((col)::text = ANY ((ARRAY['a'::character varying])::text[]))`),
//! SQLite keeps the source text. Both go through one token reader that ignores parentheses and casts.

use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Quoted(String),
    Str(String),
    Num(String),
    Cast,
    Sym(char),
}

fn tokens(sql: &str) -> Vec<Tok> {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '\'' || c == '"' || c == '`' {
            let mut s = String::new();
            i += 1;
            while i < chars.len() {
                if chars[i] == c {
                    if chars.get(i + 1) == Some(&c) {
                        s.push(c);
                        i += 2;
                        continue;
                    }
                    break;
                }
                s.push(chars[i]);
                i += 1;
            }
            i += 1;
            out.push(if c == '\'' { Tok::Str(s) } else { Tok::Quoted(s) });
        } else if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            out.push(Tok::Num(chars[start..i].iter().collect()));
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                i += 1;
            }
            out.push(Tok::Word(chars[start..i].iter().collect()));
        } else if c == ':' && chars.get(i + 1) == Some(&':') {
            out.push(Tok::Cast);
            i += 2;
        } else {
            out.push(Tok::Sym(c));
            i += 1;
        }
    }
    out
}

fn is_word(t: Option<&Tok>, words: &[&str]) -> bool {
    matches!(t, Some(Tok::Word(w)) if words.iter().any(|x| w.eq_ignore_ascii_case(x)))
}

/// Drops each `::type` cast, with its type words, length and `[]`.
fn without_casts(toks: Vec<Tok>) -> Vec<Tok> {
    let mut out = vec![];
    let mut i = 0;
    while i < toks.len() {
        if toks[i] != Tok::Cast {
            out.push(toks[i].clone());
            i += 1;
            continue;
        }
        i += 1;
        // PostgreSQL writes a negative integer as `('-1'::integer)::bigint`: the text is a number
        if let (Some(Tok::Str(text)), Some(Tok::Word(ty))) = (out.last(), toks.get(i)) {
            let integer = ["smallint", "integer", "bigint", "int", "int2", "int4", "int8"].iter().any(|t| ty.eq_ignore_ascii_case(t));
            if let (true, Ok(n)) = (integer, text.parse::<i64>()) {
                out.pop();
                if n < 0 {
                    out.push(Tok::Sym('-'));
                }
                out.push(Tok::Num(n.unsigned_abs().to_string()));
            }
        }
        // the type name, and the words that follow it (`character varying`, `double precision`)
        if !is_word(toks.get(i), &["in", "any", "array", "and", "or", "not", "is"]) && matches!(toks.get(i), Some(Tok::Word(_) | Tok::Quoted(_))) {
            i += 1;
            while is_word(toks.get(i), &["varying", "precision", "with", "without", "time", "zone"]) {
                i += 1;
            }
        }
        if toks.get(i) == Some(&Tok::Sym('(')) && matches!(toks.get(i + 1), Some(Tok::Num(_))) {
            while i < toks.len() && toks[i] != Tok::Sym(')') {
                i += 1;
            }
            i += 1;
        }
        while toks.get(i) == Some(&Tok::Sym('[')) && toks.get(i + 1) == Some(&Tok::Sym(']')) {
            i += 2;
        }
    }
    out
}

/// The column of `names` that a token names: a quoted name exactly, a bare name in any case.
fn column_of<'a>(tok: &Tok, names: &[&'a str]) -> Option<&'a str> {
    match tok {
        Tok::Quoted(q) => names.iter().copied().find(|n| n == q),
        Tok::Word(w) => names.iter().copied().find(|n| n.eq_ignore_ascii_case(w)),
        _ => None,
    }
}

/// The columns of `names` that the check names.
pub fn columns<'a>(expr: &str, names: &[&'a str]) -> BTreeSet<&'a str> {
    let toks = without_casts(tokens(expr));
    let mut found = BTreeSet::new();
    for (i, t) in toks.iter().enumerate() {
        let call = toks.get(i + 1) == Some(&Tok::Sym('(')) && matches!(t, Tok::Word(_));
        let member = i > 0 && toks[i - 1] == Tok::Sym('.');
        if !call && !member {
            found.extend(column_of(t, names));
        }
    }
    found
}

/// A value of a check list.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    Int(i64),
}

/// The column and the values of a check of the form `col IN (...)` or `col = ANY (ARRAY[...])`,
/// each value a text or an integer literal of one kind. Any other shape is `None`.
pub fn value_list<'a>(expr: &str, names: &[&'a str]) -> Option<(&'a str, Vec<Value>)> {
    let toks: Vec<Tok> = without_casts(tokens(expr)).into_iter().filter(|t| !matches!(t, Tok::Sym('(' | ')' | '[' | ']'))).collect();
    let column = column_of(toks.first()?, names)?;
    let mut i = 1;
    if is_word(toks.get(i), &["in"]) {
        i += 1;
    } else if toks.get(i) == Some(&Tok::Sym('=')) && is_word(toks.get(i + 1), &["any"]) && is_word(toks.get(i + 2), &["array"]) {
        i += 3;
    } else {
        return None;
    }
    let mut values = vec![];
    loop {
        let value = match toks.get(i)? {
            Tok::Str(s) => Value::Text(s.clone()),
            Tok::Num(n) => Value::Int(n.parse().ok()?),
            Tok::Sym('-') => {
                i += 1;
                match toks.get(i)? {
                    Tok::Num(n) => Value::Int(n.parse::<i64>().ok()?.checked_neg()?),
                    _ => return None,
                }
            }
            _ => return None,
        };
        if values.last().is_some_and(|v: &Value| std::mem::discriminant(v) != std::mem::discriminant(&value)) {
            return None;
        }
        if !values.contains(&value) {
            values.push(value);
        }
        i += 1;
        match toks.get(i) {
            None => return Some((column, values)),
            Some(Tok::Sym(',')) => i += 1,
            Some(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 3] = ["status", "rank", "Mixed"];

    #[test]
    fn reads_the_postgres_text_of_a_list() {
        let sql = "((status)::text = ANY ((ARRAY['a'::character varying, 'b c'::character varying])::text[]))";
        assert_eq!(value_list(sql, &NAMES), Some(("status", vec![Value::Text("a".into()), Value::Text("b c".into())])));
        assert_eq!(value_list("(rank = ANY (ARRAY[(1)::bigint, ('-2'::integer)::bigint]))", &NAMES), Some(("rank", vec![Value::Int(1), Value::Int(-2)])));
        assert_eq!(value_list("(rank = ANY (ARRAY[1, 'x'::integer]))", &NAMES), None);
        assert_eq!(value_list("(rank = ANY (ARRAY[1, (-2)::smallint, 3]))", &NAMES), Some(("rank", vec![Value::Int(1), Value::Int(-2), Value::Int(3)])));
        assert_eq!(value_list("((\"Mixed\")::text = ANY ((ARRAY['x'::text])::text[]))", &NAMES), Some(("Mixed", vec![Value::Text("x".into())])));
    }

    #[test]
    fn reads_the_sqlite_text_of_a_list() {
        assert_eq!(value_list("\"status\" IN ('it''s', 'b')", &NAMES), Some(("status", vec![Value::Text("it's".into()), Value::Text("b".into())])));
        assert_eq!(value_list("status in (1, 1, 2)", &NAMES), Some(("status", vec![Value::Int(1), Value::Int(2)])));
    }

    #[test]
    fn other_shapes_are_no_list() {
        for sql in [
            "status IN ('a') OR status IS NULL",
            "status NOT IN ('a')",
            "status IN ('a', 1)",
            "length(status) > 1",
            "status = 'a'",
            "status IN ('a') AND rank > 1",
            "other IN ('a')",
        ] {
            assert_eq!(value_list(sql, &NAMES), None, "{sql}");
        }
    }

    #[test]
    fn finds_the_columns_a_check_names() {
        assert_eq!(columns("((rank >= 0) AND (rank <= 10))", &NAMES), BTreeSet::from(["rank"]));
        assert_eq!(columns("(lower((status)::text) <> ''::text)", &NAMES), BTreeSet::from(["status"]));
        assert_eq!(columns("(status <> 'rank' AND \"Mixed\" > rank)", &NAMES), BTreeSet::from(["status", "Mixed", "rank"]));
        assert_eq!(columns("(1 = 1)", &NAMES), BTreeSet::new());
    }
}
