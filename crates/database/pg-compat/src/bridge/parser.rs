//! Shared admission for ordinary statements and catalog routing.

use query::DEFAULT_MAX_FILTER_DEPTH;
use sqlparser::ast::Statement;
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::keywords::Keyword;
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::{Token, TokenWithSpan, Tokenizer};

use crate::error::PgCompatError;

fn parse_error(error: ParserError) -> PgCompatError {
    PgCompatError::SqlParse(error.to_string())
}

pub(super) fn tokenize(sql: &str) -> crate::Result<Vec<TokenWithSpan>> {
    Tokenizer::new(&PostgreSqlDialect {}, sql)
        .tokenize_with_location()
        .map_err(|error| parse_error(error.into()))
}

pub(super) fn parse_tokens(tokens: Vec<TokenWithSpan>) -> crate::Result<Vec<Statement>> {
    // sqlparser can build a left-deep tree without recursing during parsing.
    // Even dropping that tree is recursive, so a visitor would be too late.
    check_depth(&tokens)?;
    let clause = unsupported_clause(&tokens);
    Parser::new(&PostgreSqlDialect {})
        .with_tokens_with_locations(tokens)
        .parse_statements()
        .map_err(|error| match clause {
            Some(clause) => PgCompatError::NotSupported(format!(
                "{clause} is not supported over the Postgres wire protocol"
            )),
            None => parse_error(error),
        })
}

/// What a table definition asks for that the parser has no place for, named
/// for the refusal: said so, not as a syntax error.
fn unsupported_clause(tokens: &[TokenWithSpan]) -> Option<&'static str> {
    let first = tokens.iter().find_map(|token| match &token.token {
        Token::Whitespace(_) => None,
        other => Some(other),
    });
    if !matches!(first, Some(Token::Word(word)) if word.quote_style.is_none()
        && (word.value.eq_ignore_ascii_case("create") || word.value.eq_ignore_ascii_case("alter")))
    {
        return None;
    }
    let words: Vec<String> = tokens
        .iter()
        .filter_map(|token| match &token.token {
            Token::Word(word) if word.quote_style.is_none() => {
                Some(word.value.to_ascii_uppercase())
            }
            _ => None,
        })
        .collect();
    if !words.iter().any(|word| word == "TABLE") {
        return None;
    }
    let has = |sequence: &[&str]| {
        words
            .windows(sequence.len())
            .any(|window| window.iter().zip(sequence).all(|(word, want)| word == want))
    };
    // `INHERITS` is a clause after the column list; elsewhere it is a name.
    // `DEFERRABLE` asks for deferral unless `NOT` precedes it.
    let significant: Vec<&Token> = tokens
        .iter()
        .map(|token| &token.token)
        .filter(|token| !matches!(token, Token::Whitespace(_)))
        .collect();
    let inherits = significant.windows(2).any(|pair| {
        matches!(pair[0], Token::RParen)
            && matches!(pair[1], Token::Word(word) if word.quote_style.is_none()
                && word.value.eq_ignore_ascii_case("inherits"))
    });
    let deferrable = words
        .iter()
        .enumerate()
        .any(|(at, word)| word == "DEFERRABLE" && (at == 0 || words[at - 1] != "NOT"));
    if inherits {
        Some("INHERITS")
    } else if has(&["NULLS", "NOT", "DISTINCT"]) {
        Some("UNIQUE NULLS NOT DISTINCT")
    } else if deferrable {
        Some("a deferrable constraint")
    } else if has(&["PARTITION", "BY"]) {
        Some("PARTITION BY")
    } else {
        None
    }
}

/// Heights of the completed left branches at each precedence, plus the
/// current operand. A comparison is a leaf; a group contributes its own height.
#[derive(Default)]
struct Depth {
    disjunction: Option<usize>,
    conjunction: Option<usize>,
    operand: usize,
}

impl Depth {
    fn join(left: Option<usize>, right: usize) -> usize {
        left.map_or(right, |height| height.max(right) + 1)
    }

    fn and_depth(&self) -> usize {
        Self::join(self.conjunction, self.operand)
    }

    fn height(&self) -> usize {
        Self::join(self.disjunction, self.and_depth())
    }
}

fn too_deep() -> PgCompatError {
    PgCompatError::SqlParse(format!(
        "expression exceeds maximum nesting depth of {DEFAULT_MAX_FILTER_DEPTH}"
    ))
}

fn check_depth(tokens: &[TokenWithSpan]) -> crate::Result<()> {
    let mut parents = Vec::new();
    let mut depth = Depth::default();
    let mut clause = None;
    let mut qualified = false;
    for token in tokens {
        if matches!(token.token, Token::Whitespace(_)) {
            continue;
        }
        let after_dot = qualified;
        qualified = token.token == Token::Period;
        match &token.token {
            Token::LParen | Token::LBracket => {
                if parents.len() == DEFAULT_MAX_FILTER_DEPTH {
                    return Err(too_deep());
                }
                parents.push((std::mem::take(&mut depth), clause.take()));
            }
            Token::RParen | Token::RBracket => {
                let child = depth.height();
                (depth, clause) = parents.pop().unwrap_or_default();
                depth.operand = depth.operand.max(child);
            }
            Token::Comma | Token::SemiColon => {
                depth = Depth::default();
                clause = None;
            }
            Token::Word(word) if word.quote_style.is_none() && !after_dot => match word.keyword {
                // Only move forward through the clauses of this SELECT. A
                // keyword used as a name must not repeatedly restart a chain.
                Keyword::WHERE if clause.is_none() => {
                    depth = Depth::default();
                    clause = Some(Keyword::WHERE);
                }
                Keyword::HAVING if clause != Some(Keyword::HAVING) => {
                    depth = Depth::default();
                    clause = Some(Keyword::HAVING);
                }
                Keyword::UNION | Keyword::INTERSECT | Keyword::EXCEPT => {
                    clause = None;
                }
                // Count BETWEEN's AND conservatively, without guessing which
                // words the SQL grammar will interpret as range bounds.
                Keyword::AND => {
                    depth.conjunction = Some(depth.and_depth());
                    depth.operand = 0;
                }
                Keyword::OR => {
                    depth = Depth {
                        disjunction: Some(depth.height()),
                        ..Depth::default()
                    };
                }
                _ => continue,
            },
            _ => continue,
        }
        if depth.height() > DEFAULT_MAX_FILTER_DEPTH {
            return Err(too_deep());
        }
    }
    Ok(())
}
