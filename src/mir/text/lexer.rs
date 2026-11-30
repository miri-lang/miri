// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The tokens of the MIR text form, and the cursor the parsers read them
//! through.

use super::ParseError;
use crate::mir::symbol::RuntimeCallee;

/// Answers the record of a runtime entry point named by its C name.
pub type RuntimeLookup<'r> = &'r dyn Fn(&str) -> Option<RuntimeCallee>;

/// One token of the text form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Token {
    /// A bare word: `[A-Za-z_][A-Za-z0-9_]*`.
    Word(String),
    /// A name written in double quotes, its escapes read.
    Quoted(String),
    /// A decimal integer, with its sign when one is written.
    Integer(i128),
    /// A decimal integer past the `i128` range, which only a `u128` holds.
    Big(u128),
    /// One of the punctuation characters, or `->`.
    Punct(&'static str),
}

/// The punctuation the text form uses, longest first.
const PUNCTUATION: [&str; 24] = [
    "->", ":=", "<", ">", "[", "]", "{", "}", "(", ")", ",", ";", ":", "?", "#", "'", "!", "+",
    "-", "*", "/", "%", ".", "=",
];

/// A token with the line and column it starts at.
#[derive(Debug, Clone)]
struct Located {
    token: Token,
    line: usize,
    column: usize,
}

/// Reads a text's tokens in order, with the record of each runtime entry
/// point the text may name.
pub(crate) struct Cursor<'r> {
    tokens: Vec<Located>,
    at: usize,
    end: (usize, usize),
    runtime: Option<RuntimeLookup<'r>>,
}

impl<'r> Cursor<'r> {
    /// The cursor over `text`'s tokens, naming runtime entry points
    /// `runtime` answers for.
    pub(crate) fn with_runtime(text: &str, runtime: RuntimeLookup<'r>) -> Result<Self, ParseError> {
        let mut cursor = Cursor::new(text)?;
        cursor.runtime = Some(runtime);
        Ok(cursor)
    }

    /// The record of the runtime entry point `name`, when one is known.
    pub(crate) fn runtime_callee(&self, name: &str) -> Option<RuntimeCallee> {
        self.runtime.and_then(|lookup| lookup(name))
    }

    /// The cursor over `text`'s tokens; an error at the first character no
    /// token starts with.
    pub(crate) fn new(text: &str) -> Result<Self, ParseError> {
        let mut scanner = Scanner {
            chars: text.chars().collect(),
            at: 0,
            line: 1,
            column: 1,
        };
        let mut tokens = Vec::new();
        while let Some(located) = scanner.next_token()? {
            tokens.push(located);
        }
        Ok(Cursor {
            tokens,
            at: 0,
            end: (scanner.line, scanner.column),
            runtime: None,
        })
    }

    /// The token at the cursor, if any.
    pub(crate) fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at).map(|located| &located.token)
    }

    /// The token at the cursor, moving past it.
    pub(crate) fn next(&mut self) -> Result<Token, ParseError> {
        let token = self.peek().cloned();
        self.at += 1;
        token.ok_or_else(|| self.error_before(self.at - 1, "the text ends here"))
    }

    /// Moves past the punctuation `punct` when it is at the cursor.
    pub(crate) fn eat(&mut self, punct: &str) -> bool {
        let is_at = matches!(self.peek(), Some(Token::Punct(p)) if *p == punct);
        if is_at {
            self.at += 1;
        }
        is_at
    }

    /// Moves past the punctuation `punct`, or fails naming it.
    pub(crate) fn require(&mut self, punct: &str) -> Result<(), ParseError> {
        if self.eat(punct) {
            return Ok(());
        }
        Err(self.error(&format!("expected `{punct}`")))
    }

    /// Moves past the bare word `word` when it is at the cursor.
    pub(crate) fn eat_word(&mut self, word: &str) -> bool {
        let is_at = matches!(self.peek(), Some(Token::Word(w)) if w == word);
        if is_at {
            self.at += 1;
        }
        is_at
    }

    /// Moves past the bare word `word`, or fails naming it.
    pub(crate) fn require_word(&mut self, word: &str) -> Result<(), ParseError> {
        if self.eat_word(word) {
            return Ok(());
        }
        Err(self.error(&format!("expected `{word}`")))
    }

    /// Whether every token has been read.
    pub(crate) fn is_done(&self) -> bool {
        self.at >= self.tokens.len()
    }

    /// An error at the token the cursor last moved past.
    pub(crate) fn error_back(&self, message: &str) -> ParseError {
        self.error_before(self.at.saturating_sub(1), message)
    }

    /// An error at the token at the cursor.
    pub(crate) fn error(&self, message: &str) -> ParseError {
        self.error_before(self.at, message)
    }

    /// An error at the token at `index`, or at the text's end past the last.
    fn error_before(&self, index: usize, message: &str) -> ParseError {
        let (line, column) =
            (self.tokens.get(index)).map_or(self.end, |located| (located.line, located.column));
        let found = match self.tokens.get(index).map(|located| &located.token) {
            Some(token) => format!(", found {}", describe(token)),
            None => String::new(),
        };
        ParseError {
            line,
            column,
            message: format!("{message}{found}"),
        }
    }
}

/// How an error names `token`.
fn describe(token: &Token) -> String {
    match token {
        Token::Word(word) => format!("`{word}`"),
        Token::Quoted(name) => format!("{name:?}"),
        Token::Integer(value) => format!("`{value}`"),
        Token::Big(value) => format!("`{value}`"),
        Token::Punct(punct) => format!("`{punct}`"),
    }
}

/// Reads characters into tokens, counting lines and columns.
struct Scanner {
    chars: Vec<char>,
    at: usize,
    line: usize,
    column: usize,
}

impl Scanner {
    /// The next token, past any white space and `//` comments; `None` at
    /// the end.
    fn next_token(&mut self) -> Result<Option<Located>, ParseError> {
        loop {
            while self.peek().is_some_and(char::is_whitespace) {
                self.bump();
            }
            if self.peek() != Some('/') || self.peek_at(1) != Some('/') {
                break;
            }
            while self.peek().is_some_and(|c| c != '\n') {
                self.bump();
            }
        }
        let Some(first) = self.peek() else {
            return Ok(None);
        };
        let (line, column) = (self.line, self.column);
        let token = match first {
            '"' => self.quoted()?,
            c if c.is_ascii_alphabetic() || c == '_' => self.word(),
            c if c.is_ascii_digit()
                || (c == '-' && self.peek_at(1).is_some_and(|d| d.is_ascii_digit())) =>
            {
                self.integer()?
            }
            _ => self.punct()?,
        };
        Ok(Some(Located {
            token,
            line,
            column,
        }))
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn peek_at(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        if c == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(c)
    }

    fn word(&mut self) -> Token {
        let mut word = String::new();
        while let Some(c) = self
            .peek()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        {
            word.push(c);
            self.bump();
        }
        Token::Word(word)
    }

    fn integer(&mut self) -> Result<Token, ParseError> {
        let (line, column) = (self.line, self.column);
        let mut digits = String::new();
        if self.peek() == Some('-') {
            digits.push('-');
            self.bump();
        }
        while let Some(c) = self.peek().filter(char::is_ascii_digit) {
            digits.push(c);
            self.bump();
        }
        if let Ok(value) = digits.parse() {
            return Ok(Token::Integer(value));
        }
        digits.parse().map(Token::Big).map_err(|_| ParseError {
            line,
            column,
            message: format!("`{digits}` is past the range of an integer the text form holds"),
        })
    }

    fn quoted(&mut self) -> Result<Token, ParseError> {
        let (line, column) = (self.line, self.column);
        self.bump();
        let mut name = String::new();
        loop {
            match self.bump() {
                Some('"') => return Ok(Token::Quoted(name)),
                Some('\\') => match self.bump() {
                    Some(c @ ('"' | '\\')) => name.push(c),
                    Some('n') => name.push('\n'),
                    _ => {
                        return Err(self.error_at(
                            line,
                            column,
                            "an escape reads `\\\"`, `\\\\` or `\\n`",
                        ))
                    }
                },
                Some(c) => name.push(c),
                None => return Err(self.error_at(line, column, "a quoted name is not closed")),
            }
        }
    }

    fn punct(&mut self) -> Result<Token, ParseError> {
        let rest: String = self.chars[self.at..].iter().take(2).collect();
        let Some(punct) = PUNCTUATION.iter().find(|punct| rest.starts_with(**punct)) else {
            let found = self.peek().unwrap_or(' ');
            return Err(self.error_at(
                self.line,
                self.column,
                &format!("no token starts with `{found}`"),
            ));
        };
        for _ in 0..punct.chars().count() {
            self.bump();
        }
        Ok(Token::Punct(punct))
    }

    fn error_at(&self, line: usize, column: usize, message: &str) -> ParseError {
        ParseError {
            line,
            column,
            message: message.to_string(),
        }
    }
}
