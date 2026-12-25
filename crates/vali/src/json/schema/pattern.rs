//! Which patterns of the `regex` crate have the same meaning in ECMA-262 with the `u` flag.
//! The answer is yes only for the forms in this list. Each other form can differ, or is an error there.

use regex_syntax::ast::parse::Parser;
use regex_syntax::ast::{Ast, AssertionKind, ClassSet, ClassSetItem, GroupKind, HexLiteralKind, Literal, LiteralKind, Repetition, RepetitionKind, SpecialLiteralKind};

/// The characters that ECMA-262 takes as text only after a `\`.
const SYNTAX: &str = r"^$\.*+?()[]{}|";

pub fn is_portable(pattern: &str) -> bool {
    Parser::new().parse(pattern).is_ok_and(|ast| is_same(pattern, &ast))
}

fn is_same(pattern: &str, ast: &Ast) -> bool {
    let all = |parts: &[Ast]| parts.iter().all(|part| is_same(pattern, part));
    match ast {
        Ast::Empty(_) => true,
        Ast::Literal(literal) => is_same_literal(literal, false),
        Ast::Assertion(assertion) => matches!(assertion.kind, AssertionKind::StartLine | AssertionKind::EndLine),
        Ast::Repetition(repetition) => is_same_count(pattern, repetition) && !matches!(*repetition.ast, Ast::Assertion(_) | Ast::Repetition(_)) && is_same(pattern, &repetition.ast),
        Ast::Group(group) => {
            let is_plain = match &group.kind {
                GroupKind::CaptureIndex(_) => true,
                GroupKind::NonCapturing(flags) => flags.items.is_empty(),
                GroupKind::CaptureName { .. } => false,
            };
            is_plain && is_same(pattern, &group.ast)
        }
        Ast::Alternation(alternation) => all(&alternation.asts),
        Ast::Concat(concat) => all(&concat.asts),
        Ast::ClassBracketed(class) => match &class.kind {
            ClassSet::Item(ClassSetItem::Union(union)) => is_same_class(&union.items),
            ClassSet::Item(item) => is_same_class(std::slice::from_ref(item)),
            ClassSet::BinaryOp(_) => false,
        },
        // `.` also matches a `\r` here, and `\d`, `\w`, `\s` and `\p` have other characters.
        Ast::Flags(_) | Ast::Dot(_) | Ast::ClassUnicode(_) | Ast::ClassPerl(_) => false,
    }
}

/// `{2, 3}` with a space is a count only here.
fn is_same_count(pattern: &str, repetition: &Repetition) -> bool {
    let source = &pattern[repetition.op.span.start.offset..repetition.op.span.end.offset];
    match repetition.op.kind {
        RepetitionKind::ZeroOrOne | RepetitionKind::ZeroOrMore | RepetitionKind::OneOrMore => true,
        RepetitionKind::Range(_) => source.starts_with('{') && source[1..].starts_with(|c: char| c.is_ascii_digit()) && source.chars().all(|c| c.is_ascii_digit() || matches!(c, '{' | ',' | '}' | '?')),
    }
}

fn is_same_class(items: &[ClassSetItem]) -> bool {
    items.iter().enumerate().all(|(i, item)| match item {
        ClassSetItem::Literal(literal) if is_verbatim(literal, '-') => i == 0 || i + 1 == items.len(),
        ClassSetItem::Literal(literal) => is_same_literal(literal, true),
        ClassSetItem::Range(range) => [&range.start, &range.end].into_iter().all(|end| !is_verbatim(end, '-') && is_same_literal(end, true)),
        _ => false,
    })
}

fn is_verbatim(literal: &Literal, c: char) -> bool {
    literal.kind == LiteralKind::Verbatim && literal.c == c
}

fn is_same_literal(literal: &Literal, in_class: bool) -> bool {
    let c = literal.c;
    match &literal.kind {
        LiteralKind::Verbatim if in_class => !matches!(c, '[' | ']' | '\\'),
        LiteralKind::Verbatim => !SYNTAX.contains(c),
        LiteralKind::Meta | LiteralKind::Superfluous => SYNTAX.contains(c) || c == '/' || (in_class && c == '-'),
        LiteralKind::HexFixed(kind) => matches!(kind, HexLiteralKind::X | HexLiteralKind::UnicodeShort),
        LiteralKind::HexBrace(kind) => *kind == HexLiteralKind::UnicodeShort,
        LiteralKind::Special(kind) => {
            matches!(kind, SpecialLiteralKind::Tab | SpecialLiteralKind::LineFeed | SpecialLiteralKind::CarriageReturn | SpecialLiteralKind::FormFeed | SpecialLiteralKind::VerticalTab)
        }
        LiteralKind::Octal => false,
    }
}

#[cfg(test)]
mod tests;
