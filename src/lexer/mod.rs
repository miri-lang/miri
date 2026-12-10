// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use logos::Logos;

use crate::error::foreign_syntax::{ForeignForm, SymbolOperator};
use crate::error::syntax::{Span, SyntaxError, SyntaxErrorKind};

pub mod escape;
pub mod formatted_string;
pub mod regex;
mod signature;
pub mod terminal;
pub mod token;
pub mod utils;

pub use token::{RegexToken, Token, TokenSpan};
pub use utils::token_to_string;

use self::formatted_string::lex_formatted_string;
use self::regex::parse_regex_literal;
use self::signature::SignatureTracker;

const TAB_WIDTH: usize = 4;

/// A comment buffered by the lexer, with its span and position relative to code.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BufferedComment {
    /// The text of the comment (including // or /* */).
    pub text: String,
    /// Where the comment appears in the source.
    pub span: Span,
    /// True if the comment begins on its own line, false if it follows code.
    pub is_leading: bool,
}

/// One step of `generate_token`: emit a token, surface an error, or continue scanning.
enum Step {
    Emit(TokenSpan),
    Fail(SyntaxError),
    Continue,
}

impl From<Result<(), SyntaxError>> for Step {
    fn from(result: Result<(), SyntaxError>) -> Self {
        match result {
            Ok(()) => Step::Continue,
            Err(e) => Step::Fail(e),
        }
    }
}

/// What `dispatch_token` should do with a raw token from the inner logos lexer.
pub(crate) enum LexAction {
    ContinueWith(LexerWork),
    TrackOpen(BracketLevel),
    TrackClose(BracketLevel),
    Regex(char),
    PromoteToString,
    FormattedString(char),
    Invalid(SyntaxErrorKind),
    BufferComment,
    EmitAsIs,
}

/// Continuation work the lexer must run before yielding the next token.
pub(crate) enum LexerWork {
    NestedComment,
    Newline,
    FloatOrRange,
}

/// Bracketing categories tracked for indentation suppression.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BracketLevel {
    Paren,
    Bracket,
    Brace,
}

/// One entry in the open-bracket stack: the kind of bracket, the
/// `indent_level` that was active when it opened, and whether it is a `fn`'s
/// parameter list.
struct OpenBracket {
    kind: BracketLevel,
    indent_baseline: usize,
    opens_parameters: bool,
}

/// Indentation-aware lexer for Miri source code.
///
/// Wraps a `logos` lexer and adds indentation tracking, producing
/// synthetic `Indent`/`Dedent` tokens for significant whitespace.
pub struct Lexer<'source> {
    inner: logos::Lexer<'source, Token>,
    source: &'source str,
    pending_tokens_stack: Vec<TokenSpan>,
    indent_stack: Vec<usize>,
    indent_level: usize,
    eof_handled: bool,
    /// Stack of currently-open bracket pairs (any of `(`, `[`, `{`), each
    /// carrying the `indent_level` that was active when it opened. The
    /// baseline is used to detect whether a newline inside the bracket lies
    /// in a nested code block that the bracket itself opened (e.g. a
    /// multi-statement lambda body passed as an argument) — only then should
    /// `ExpressionStatementEnd` fire inside the bracket; otherwise the
    /// newline is just whitespace continuing the expression.
    open_brackets: Vec<OpenBracket>,
    previous_tokens: [Option<Token>; 2],
    previous_tokens_count: usize,
    /// The function signature being read, which decides whether an indented
    /// line inside a bracket opens an anonymous function's block.
    signature: SignatureTracker,
    /// Pending comments not yet claimed by the parser.
    pending_comments: Vec<BufferedComment>,
}

impl<'source> Iterator for Lexer<'source> {
    type Item = Result<TokenSpan, SyntaxError>;

    fn next(&mut self) -> Option<Self::Item> {
        let item = self.generate_token();
        if let Some(Ok((token, span))) = &item {
            if !self.have_previous_tokens() {
                self.set_margin(span.start);
            }
            self.memorize_token(token.clone());
            self.signature.follow(token, self.open_brackets.len());
        }
        item
    }
}

impl<'source> Lexer<'source> {
    const MAX_PREVIOUS_TOKENS: usize = 2;

    /// Creates a new lexer for the given source string.
    pub fn new(source: &'source str) -> Self {
        Lexer {
            inner: Token::lexer(source),
            source,
            pending_tokens_stack: Vec::new(),
            indent_stack: vec![0],
            indent_level: 0,
            eof_handled: false,
            open_brackets: Vec::new(),
            previous_tokens: [None, None],
            previous_tokens_count: 0,
            signature: SignatureTracker::default(),
            pending_comments: Vec::new(),
        }
    }

    fn generate_token(&mut self) -> Option<Result<TokenSpan, SyntaxError>> {
        loop {
            if let Some(item) = self.pending_tokens_stack.pop() {
                return Some(Ok(item));
            }

            let token = match self.inner.next() {
                Some(Ok(t)) => t,
                Some(Err(_)) => {
                    let mut error = self.span_error(SyntaxErrorKind::InvalidToken);
                    let position = self.inner.span().start;
                    if let Some(form) = self
                        .macro_bang_at(position)
                        .or_else(|| self.negation_bang_at(position))
                    {
                        error = error.with_foreign_form(form);
                    }
                    return Some(Err(error));
                }
                None => return self.finalize_eof(),
            };
            let span = self.inner.span();

            match self.dispatch_token(token, span.start, span.end) {
                Step::Emit(item) => return Some(Ok(item)),
                Step::Fail(err) => return Some(Err(err)),
                Step::Continue => {}
            }
        }
    }

    fn dispatch_token(&mut self, token: Token, start: usize, end: usize) -> Step {
        match token.lex_action() {
            LexAction::ContinueWith(work) => match work {
                LexerWork::NestedComment => self.lex_nested_comment().into(),
                LexerWork::Newline => self.lex_newline_if_have_previous().into(),
                LexerWork::FloatOrRange => self.lex_float_or_range().into(),
            },
            LexAction::TrackOpen(level) => {
                self.bump_open(level);
                Step::Emit((token, Span::new(start, end)))
            }
            LexAction::TrackClose(_level) => {
                self.bump_close();
                Step::Emit((token, Span::new(start, end)))
            }
            LexAction::Regex(quote) => self.dispatch_regex_literal(quote, start, end),
            LexAction::PromoteToString => self.dispatch_string(start, end),
            LexAction::FormattedString(quote) => self.dispatch_formatted_string(quote),
            LexAction::Invalid(kind) => Step::Fail(error_at(kind, start, end)),
            LexAction::BufferComment => self.buffer_comment(start, end),
            LexAction::EmitAsIs => Step::Emit((token, Span::new(start, end))),
        }
    }

    fn lex_newline_if_have_previous(&mut self) -> Result<(), SyntaxError> {
        if self.have_previous_tokens() {
            self.lex_newline()?;
        }
        Ok(())
    }

    fn bump_open(&mut self, level: BracketLevel) {
        let opens_parameters = level == BracketLevel::Paren && self.signature.opens_parameters();
        self.open_brackets.push(OpenBracket {
            kind: level,
            indent_baseline: self.indent_level,
            opens_parameters,
        });
    }

    fn bump_close(&mut self) {
        let closed = self.open_brackets.pop();
        if closed.is_some_and(|bracket| bracket.opens_parameters) {
            self.signature.close_parameters(self.open_brackets.len());
        }
    }

    fn dispatch_regex_literal(&mut self, quote: char, start: usize, end: usize) -> Step {
        match parse_regex_literal(&self.inner, quote) {
            Ok(regex) => Step::Emit((Token::Regex(regex), Span::new(start, end))),
            Err(e) => Step::Fail(e),
        }
    }

    /// Emits a quoted string, refusing it at an escape the language does not
    /// define. The slice holds both quotes, so the body starts one byte in.
    fn dispatch_string(&self, start: usize, end: usize) -> Step {
        let slice = self.inner.slice();
        let body = slice
            .get(1..slice.len().saturating_sub(1))
            .unwrap_or_default();
        match escape::refuse_unknown_escape(body, start + 1) {
            Ok(()) => Step::Emit((Token::String, Span::new(start, end))),
            Err(error) => Step::Fail(error),
        }
    }

    fn dispatch_formatted_string(&mut self, quote: char) -> Step {
        match lex_formatted_string(&mut self.inner, &mut self.pending_tokens_stack, quote) {
            Ok(()) => Step::Continue,
            Err(e) => Step::Fail(e),
        }
    }

    /// Recognizes a macro invocation at `position`, which Miri has no syntax for.
    ///
    /// `!` is not a Miri token at all, so it reaches here as an invalid one. It
    /// is a macro call rather than a stray character when a name runs up to it
    /// and a call follows, as in `println!("hi")`. The name is read from the
    /// source rather than from the emitted-token history, so the recognition
    /// does not depend on how far that history happens to reach.
    fn macro_bang_at(&self, position: usize) -> Option<ForeignForm> {
        if self.source.as_bytes().get(position) != Some(&b'!') {
            return None;
        }

        let name = self.source.get(..position)?;
        let ends_a_name = name
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_');
        if !ends_a_name {
            return None;
        }

        let after = self.source.get(position + 1..)?;
        if !after.trim_start().starts_with('(') {
            return None;
        }

        Some(ForeignForm::MacroBang {
            bang_start: position,
        })
    }

    /// Recognizes `!` used as logical negation at `position`.
    ///
    /// A `!` that no name runs up to and that an operand follows — `!done`,
    /// `!s.is_empty()`, `!(a or b)` — is the negation Miri spells `not`.
    fn negation_bang_at(&self, position: usize) -> Option<ForeignForm> {
        if self.source.as_bytes().get(position) != Some(&b'!') {
            return None;
        }
        let follows_a_name = self
            .source
            .get(..position)?
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let starts_an_operand = self
            .source
            .get(position + 1..)?
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '(');
        if follows_a_name || !starts_an_operand {
            return None;
        }
        Some(ForeignForm::SymbolOperator {
            start: position,
            operator: SymbolOperator::Not,
        })
    }

    fn span_error(&self, kind: SyntaxErrorKind) -> SyntaxError {
        let span = self.inner.span();
        SyntaxError::new(kind, Span::new(span.start, span.end))
    }

    fn finalize_eof(&mut self) -> Option<Result<TokenSpan, SyntaxError>> {
        if self.eof_handled {
            return None;
        }
        self.eof_handled = true;
        let source_len = self.source.len();

        // Guards on emitting a trailing ExpressionStatementEnd:
        //  - indent_stack > 1 skips sub-lexers that lex a single expression
        //    (e.g. formatted-string interpolations).
        //  - previous token != Indent skips empty indented blocks at EOF.
        let needs_ese = self.indent_stack.len() > 1
            && !self.match_previous_token(Token::Indent)
            && self.is_expression_statement_end();

        while self.indent_stack.len() > 1 {
            self.pending_tokens_stack
                .push((Token::Dedent, Span::new(source_len, source_len)));
            self.indent_stack.pop();
        }

        // Pushed last so it pops first (stack is LIFO).
        if needs_ese {
            self.pending_tokens_stack.push((
                Token::ExpressionStatementEnd,
                Span::new(source_len, source_len),
            ));
        }

        self.pending_tokens_stack.pop().map(Ok)
    }

    fn lex_nested_comment(&mut self) -> Result<(), SyntaxError> {
        let src = self.inner.source();
        // Byte view so multi-byte chars inside the comment do not panic the slice.
        let bytes = src.as_bytes();
        let mut depth = 1;
        let mut i = self.inner.span().end;

        while i + 1 < src.len() {
            match (bytes[i], bytes[i + 1]) {
                (b'/', b'*') => {
                    depth += 1;
                    i += 2;
                }
                (b'*', b'/') => {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        let start = self.inner.span().start;
                        let bump_len = i - start - 2;
                        self.inner.bump(bump_len);
                        self.record_comment(start, i);
                        return Ok(());
                    }
                }
                _ => i += 1,
            }
        }

        Err(SyntaxError::new(
            SyntaxErrorKind::UnclosedMultilineComment,
            Span::new(self.inner.span().start, self.inner.span().end),
        ))
    }

    fn lex_newline(&mut self) -> Result<(), SyntaxError> {
        let token_end = self.inner.span().end;
        let scan = scan_indent(self.inner.source(), self.inner.span().end);

        if scan.found_comment || scan.found_newline {
            return Ok(());
        }

        // A line that begins with `.<ident-or-digit>` continues the previous
        // expression as a member-access / method-call chain. Emit no
        // statement terminator and apply no indent change for such lines.
        if is_leading_dot_continuation(self.inner.source(), scan.content_start) {
            return Ok(());
        }

        // A line that leaves a code block opened inside a bracket ends the
        // block's last statement, as it does outside every bracket, so a block
        // has one shape wherever it is written.
        let line_ends_a_statement = self.is_expression_statement_end();
        // Whitespace after the last line is not a line: indenting it opens
        // nothing, and the blocks still open are closed at end of input.
        if !scan.reached_end {
            self.apply_indent_change(scan.indent_len, token_end)?;
        }
        self.signature.end_line();

        if line_ends_a_statement || self.is_expression_statement_end() {
            self.pending_tokens_stack.push((
                Token::ExpressionStatementEnd,
                Span::new(token_end, token_end),
            ));
        }

        Ok(())
    }

    fn apply_indent_change(
        &mut self,
        indent_len: usize,
        token_end: usize,
    ) -> Result<(), SyntaxError> {
        // indent_stack is seeded with [0] and never empty under well-formed input,
        // but a malformed lookahead can deplete it — surface as IndentationMismatch.
        let last_indent = match self.indent_stack.last() {
            Some(&indent) => indent,
            None => {
                return Err(SyntaxError::new(
                    SyntaxErrorKind::IndentationMismatch,
                    Span::new(token_end, token_end),
                ));
            }
        };

        if indent_len > last_indent {
            // TODO: a lambda signature opens its body's block only under an
            // open parenthesis, so a block-bodied closure in a list or map
            // literal outside every call gets no `Indent` and is refused. The
            // signature already decides; the open-parenthesis condition is
            // what still refuses it.
            if self.is_outside_paired_tokens()
                || (self.has_open_paren()
                    && self.signature.ends_signature(self.open_brackets.len()))
            {
                self.push_indent(token_end, indent_len);
            }
            return Ok(());
        }

        if indent_len < last_indent {
            if !self.indent_stack.contains(&indent_len) {
                return Err(SyntaxError::new(
                    SyntaxErrorKind::IndentationMismatch,
                    Span::new(token_end, token_end),
                ));
            }
            while let Some(&top) = self.indent_stack.last() {
                if indent_len < top {
                    self.push_dedent(token_end);
                } else {
                    break;
                }
            }
        }

        Ok(())
    }

    fn lex_float_or_range(&mut self) -> Result<(), SyntaxError> {
        let src = self.inner.source();
        let lookahead_cursor = self.inner.span().end;

        // Security invariant: inspect single bytes on src.as_bytes() instead of slicing `&src[x..x+1]`,
        // which panics when `lookahead_cursor` lands on a multi-byte UTF-8 character (Compiler DoS).
        if lookahead_cursor < src.len() {
            let next_byte = src.as_bytes()[lookahead_cursor];
            if next_byte == b'.' {
                self.split_range(lookahead_cursor);
                return Ok(());
            }
            if next_byte.is_ascii_alphabetic() {
                self.split_int_dot();
                return Ok(());
            }
        }

        self.pending_tokens_stack.push((
            Token::Float,
            Span::new(self.inner.span().start, self.inner.span().end),
        ));

        Ok(())
    }

    fn split_range(&mut self, lookahead_cursor: usize) {
        let src = self.inner.source();
        let range_start = lookahead_cursor - 1;
        let range_end = lookahead_cursor + 1;

        let int_span = Span::new(self.inner.span().start, range_start);
        // Security invariant: inspect byte array to avoid slicing across non-ASCII UTF-8 boundaries.
        if range_end < src.len() && src.as_bytes()[range_end] == b'=' {
            self.pending_tokens_stack
                .push((Token::RangeInclusive, Span::new(range_start, range_end + 1)));
            self.inner.bump(2);
        } else {
            self.pending_tokens_stack
                .push((Token::Range, Span::new(range_start, range_end)));
            self.inner.bump(1);
        }
        self.pending_tokens_stack.push((Token::Int, int_span));
    }

    fn split_int_dot(&mut self) {
        let end = self.inner.span().end;
        let start = self.inner.span().start;
        self.pending_tokens_stack
            .push((Token::Dot, Span::new(end - 1, end)));
        self.pending_tokens_stack
            .push((Token::Int, Span::new(start, end - 1)));
    }

    fn memorize_token(&mut self, token: Token) {
        if self.previous_tokens_count == Self::MAX_PREVIOUS_TOKENS {
            self.previous_tokens[0] = self.previous_tokens[1].take();
            self.previous_tokens[1] = Some(token);
        } else {
            self.previous_tokens[self.previous_tokens_count] = Some(token);
            self.previous_tokens_count += 1;
        }
    }

    fn have_previous_tokens(&self) -> bool {
        self.previous_tokens_count > 0
    }

    /// Takes the indentation of the first token's line as the source's margin.
    ///
    /// The first line of code sets the margin rather than opening a block: a
    /// file indented as a whole reads as the same file written from column
    /// zero, and every later line is measured against that margin.
    fn set_margin(&mut self, first_token_start: usize) {
        if let [margin] = self.indent_stack.as_mut_slice() {
            *margin = indentation_before(self.source, first_token_start);
        }
    }

    fn match_previous_token(&self, token: Token) -> bool {
        if self.previous_tokens_count == 0 {
            return false;
        }
        self.previous_tokens[self.previous_tokens_count - 1].as_ref() == Some(&token)
    }

    fn push_indent(&mut self, i: usize, indent_len: usize) {
        self.pending_tokens_stack
            .push((Token::Indent, Span::new(i, i)));
        self.indent_stack.push(indent_len);
        self.indent_level += 1;
    }

    fn push_dedent(&mut self, i: usize) {
        self.pending_tokens_stack
            .push((Token::Dedent, Span::new(i, i)));
        self.indent_stack.pop();
        self.indent_level -= 1;
    }

    fn is_outside_paired_tokens(&self) -> bool {
        self.open_brackets.is_empty()
    }

    fn has_open_paren(&self) -> bool {
        self.open_brackets
            .iter()
            .any(|b| b.kind == BracketLevel::Paren)
    }

    /// True when the current position sits inside a code block — i.e. inside
    /// an indented scope where statements are separated by newlines. At the
    /// top level of the file this is `indent_level > 0`; inside a bracket
    /// pair it is `indent_level > baseline` where `baseline` is the
    /// `indent_level` recorded when the innermost bracket opened. Argument
    /// lists, binary expressions and collection literals do not push an
    /// `Indent` token, so their continuation lines stay equal to the
    /// baseline and are NOT treated as code blocks.
    fn is_inside_code_block(&self) -> bool {
        let baseline = self
            .open_brackets
            .last()
            .map(|b| b.indent_baseline)
            .unwrap_or(0);
        self.indent_level > baseline
    }

    /// A newline terminates a statement either at top level (outside every
    /// bracket pair) or inside a nested code block that the lexer opened
    /// with an `Indent` token (e.g. a multi-statement lambda body passed as
    /// an argument). Inside a plain `(...)`, `[...]`, or `{...}` with no
    /// nested code block, a newline is whitespace and emits nothing.
    fn is_expression_statement_end(&self) -> bool {
        (self.is_outside_paired_tokens() || self.is_inside_code_block())
            && !self.match_previous_token(Token::ExpressionStatementEnd)
    }

    /// Buffers a comment without emitting it to the token stream, then continues.
    fn buffer_comment(&mut self, start: usize, end: usize) -> Step {
        self.record_comment(start, end);
        Step::Continue
    }

    /// Records the comment spanning `start..end` so the parser can claim it.
    ///
    /// A comment never reaches the token stream. Both comment forms are kept,
    /// because a command that rewrites a file from the tree would otherwise
    /// delete whichever form it did not record.
    fn record_comment(&mut self, start: usize, end: usize) {
        let text = self.source.get(start..end).unwrap_or("").to_string();
        let is_leading = self.comment_is_leading(start);
        self.pending_comments.push(BufferedComment {
            text,
            span: Span::new(start, end),
            is_leading,
        });
    }

    /// Determines whether a comment at the given source position is leading or trailing.
    ///
    /// A comment is leading if it is the first non-whitespace on its line.
    /// It is trailing if it follows other code on the same line.
    fn comment_is_leading(&self, comment_start: usize) -> bool {
        // Scan backward from comment start to find the previous newline or start of file.
        let mut pos = comment_start;
        while pos > 0 {
            pos -= 1;
            match self.source.as_bytes().get(pos) {
                Some(b'\n') | Some(b'\r') => {
                    // Found newline; check if anything but whitespace is between it and comment.
                    let line_start = pos + 1;
                    let between = self.source.get(line_start..comment_start).unwrap_or("");
                    return between.trim().is_empty();
                }
                Some(c) if !c.is_ascii_whitespace() => {
                    // Found non-whitespace before comment on same line; it's trailing.
                    return false;
                }
                _ => {}
            }
        }
        // Reached start of file; comment is leading if nothing but whitespace before it.
        self.source
            .get(0..comment_start)
            .unwrap_or("")
            .trim()
            .is_empty()
    }

    /// Resumes lexing at `offset`, discarding every trace of the region before
    /// it.
    ///
    /// The parser calls this to pick up at a top-level declaration boundary
    /// after a fault, so one invocation can report the faults in several
    /// declarations. Everything the abandoned region left behind — buffered
    /// comments, an unfinished formatted string, open brackets, and the
    /// indentation stack — is dropped, because the boundary is a line that
    /// starts in column zero and none of that state is in scope there.
    ///
    /// Spans stay absolute: the inner lexer is rebuilt over the whole source
    /// and advanced to `offset`, so a diagnostic reported after a resume points
    /// at the same byte a single-pass parse would have named. An `offset` that
    /// is not a character boundary resumes at end of input instead, leaving the
    /// parse to finish rather than slicing a code point in half.
    pub fn resume_at(&mut self, offset: usize) {
        let offset = if self.source.is_char_boundary(offset) {
            offset
        } else {
            self.source.len()
        };

        self.inner = Token::lexer(self.source);
        self.inner.bump(offset);
        self.pending_tokens_stack.clear();
        self.indent_stack = vec![0];
        self.indent_level = 0;
        self.eof_handled = false;
        self.open_brackets.clear();
        self.previous_tokens = [None, None];
        self.previous_tokens_count = 0;
        self.signature = SignatureTracker::default();
        self.pending_comments.clear();
    }

    /// Takes the pending comments that begin their own line, leaving any that
    /// follow code where they are.
    ///
    /// The parser is one token ahead of the statement it is building, so both
    /// kinds can be pending at once: a comment written after the previous
    /// statement's code belongs to that statement, while a comment on its own
    /// line belongs to the statement about to be parsed. Taking them
    /// separately is what keeps the two from being confused.
    pub fn take_leading_comments(&mut self) -> Vec<BufferedComment> {
        self.take_comments(true)
    }

    /// Takes the pending comments on their own lines that are indented at
    /// least `column` deep, up to the first one indented less.
    ///
    /// The comments below a block's last statement are read before the
    /// dedent that ends the block, so the block's own tail comments and the
    /// ones written at the outer level, above whatever follows the block,
    /// are pending together. Only the first are the block's; the rest stay
    /// pending for the next statement to claim.
    pub fn take_leading_comments_indented(&mut self, column: usize) -> Vec<BufferedComment> {
        if self.pending_comments.is_empty() {
            return Vec::new();
        }
        let pending = std::mem::take(&mut self.pending_comments);
        let mut taken = Vec::new();
        let mut reached_outer_level = false;
        for comment in pending {
            if comment.is_leading && !reached_outer_level {
                if self.column_of(comment.span.start) >= column {
                    taken.push(comment);
                    continue;
                }
                reached_outer_level = true;
            }
            self.pending_comments.push(comment);
        }
        taken
    }

    /// The column of byte `offset` in the source: its distance from the start
    /// of its line, in bytes.
    pub fn column_of(&self, offset: usize) -> usize {
        let before = self.source.get(..offset).unwrap_or(self.source);
        before
            .rfind('\n')
            .map_or(before.len(), |newline| before.len() - newline - 1)
    }

    /// Takes the pending comments that follow code on their own line.
    pub fn take_trailing_comments(&mut self) -> Vec<BufferedComment> {
        self.take_comments(false)
    }

    /// Removes and returns the pending comments whose position matches
    /// `leading`, preserving the order of both what is taken and what stays.
    fn take_comments(&mut self, leading: bool) -> Vec<BufferedComment> {
        // Fast path: when no comments are buffered (the overwhelmingly common case during parsing),
        // return an empty vector without performing any heap allocations.
        if self.pending_comments.is_empty() {
            return Vec::new();
        }

        let pending = std::mem::take(&mut self.pending_comments);
        let mut taken = Vec::new();
        for comment in pending {
            if comment.is_leading == leading {
                taken.push(comment);
            } else {
                self.pending_comments.push(comment);
            }
        }
        taken
    }
}

fn error_at(kind: SyntaxErrorKind, start: usize, end: usize) -> SyntaxError {
    SyntaxError::new(kind, Span::new(start, end))
}

struct IndentScan {
    indent_len: usize,
    found_comment: bool,
    found_newline: bool,
    /// The line holds nothing but whitespace up to the end of input.
    reached_end: bool,
    /// Byte offset of the first non-whitespace, non-comment-introducer
    /// character on the line — i.e. where the line's content begins.
    content_start: usize,
}

fn scan_indent(src: &str, mut cursor: usize) -> IndentScan {
    let mut indent_len = 0;
    let mut found_comment = false;
    let mut found_newline = false;
    // Byte view so a multi-byte first char on the next line does not panic the slice.
    let bytes = src.as_bytes();

    while cursor < src.len() {
        match bytes[cursor] {
            b' ' => indent_len += 1,
            b'\t' => indent_len += TAB_WIDTH,
            b'/' => {
                if cursor + 1 < src.len() {
                    let next = bytes[cursor + 1];
                    if next == b'/' || next == b'*' {
                        found_comment = true;
                    }
                }
                break;
            }
            b'\n' | b'\r' => {
                found_newline = true;
                break;
            }
            _ => break,
        }
        cursor += 1;
    }

    IndentScan {
        indent_len,
        found_comment,
        found_newline,
        reached_end: cursor >= src.len(),
        content_start: cursor,
    }
}

/// The indentation of the line holding `offset`, when only whitespace precedes
/// `offset` on it; zero when something else is written before it.
fn indentation_before(src: &str, offset: usize) -> usize {
    let bytes = src.as_bytes();
    let end = offset.min(bytes.len());
    let line_start = bytes[..end]
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |newline| newline + 1);
    bytes[line_start..end]
        .iter()
        .try_fold(0, |width, &byte| match byte {
            b' ' => Some(width + 1),
            b'\t' => Some(width + TAB_WIDTH),
            _ => None,
        })
        .unwrap_or(0)
}

/// A continuation line starts with a `.` followed by an identifier or digit
/// (e.g. `.foo()`, `.field`, `.0`). Such a line continues the previous
/// expression as a member-access chain, so the lexer must suppress the
/// statement terminator and any indent change between the lines.
///
/// `..` and `..=` (range operators) are explicitly NOT continuations.
fn is_leading_dot_continuation(src: &str, content_start: usize) -> bool {
    let bytes = src.as_bytes();
    if bytes.get(content_start).copied() != Some(b'.') {
        return false;
    }
    matches!(
        bytes.get(content_start + 1).copied(),
        Some(c) if c.is_ascii_alphanumeric() || c == b'_'
    )
}
