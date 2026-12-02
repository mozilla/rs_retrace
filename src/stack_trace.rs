// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::cmp::Ordering;
use std::fmt::Write;
use std::ops::Range;

use hashbrown::{hash_set::Entry, HashSet};

use crate::symbols::{MethodId, Symbols};
use crate::{Alternatives, Frame, FrameRef, RetraceContext, Retracer};

/// Formatting options for the built-in JVM stack trace parser.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RetraceOptions {
    /// Include the original return and parameter types when known.
    pub verbose: bool,
}

/// Receives the output lines for one input line.
trait Lines {
    /// Starts a new output line and returns the buffer to append it to.
    fn next_line(&mut self) -> &mut String;
}

impl Lines for Vec<String> {
    fn next_line(&mut self) -> &mut String {
        self.push(String::new());
        self.last_mut().unwrap()
    }
}

/// Appends lines to one output string, separated by a line ending.
struct Joined<'o> {
    output: &'o mut String,
    separator: &'o str,
    empty: bool,
}

impl Lines for Joined<'_> {
    fn next_line(&mut self) -> &mut String {
        if !std::mem::replace(&mut self.empty, false) {
            self.output.push_str(self.separator);
        }
        self.output
    }
}

impl Retracer {
    /// Retraces a JVM/Android stack trace while preserving surrounding text,
    /// newline style, and the presence of a final newline.
    pub fn retrace_stack_trace(&self, trace: &str) -> String {
        self.retrace_stack_trace_with_options(trace, RetraceOptions::default())
    }

    /// Retraces a text stack trace using the supplied formatting options.
    pub fn retrace_stack_trace_with_options(&self, trace: &str, options: RetraceOptions) -> String {
        let mut context = RetraceContext::default();
        let mut alternatives = Alternatives::default();
        let mut output = String::with_capacity(trace.len() + trace.len() / 2);
        let mut last_ending = "\n";
        for (line, ending) in trace_lines(trace) {
            let separator = if ending.is_empty() {
                last_ending
            } else {
                ending
            };
            let mut lines = Joined {
                output: &mut output,
                separator,
                empty: true,
            };
            self.retrace_line_into(line, &mut context, options, &mut alternatives, &mut lines);
            if !ending.is_empty() {
                last_ending = ending;
                if !lines.empty {
                    output.push_str(ending);
                }
            }
        }
        output
    }

    /// Retraces a single text line using the context from the previous line.
    /// Inline frames and alternatives can produce multiple lines. A removed
    /// compiler frame can produce zero lines.
    pub fn retrace_line(
        &self,
        line: &str,
        context: &mut RetraceContext,
        options: RetraceOptions,
    ) -> Vec<String> {
        let mut lines = Vec::new();
        self.retrace_line_into(
            line,
            context,
            options,
            &mut Alternatives::default(),
            &mut lines,
        );
        lines
    }

    fn retrace_line_into<'a>(
        &'a self,
        line: &'a str,
        context: &mut RetraceContext,
        options: RetraceOptions,
        result: &mut Alternatives<'a>,
        lines: &mut impl Lines,
    ) {
        if let Some(parsed) = ParsedFrame::parse(line) {
            result.clear();
            self.lookup_frame_into(parsed.frame, None, context, result);
            let mut alternatives = result.iter();
            match (alternatives.next(), alternatives.next()) {
                (None, _) => return,
                (Some(frames), None) => {
                    for frame in frames {
                        parsed.render(
                            lines.next_line(),
                            &self.symbols,
                            frame,
                            options.verbose,
                            false,
                        );
                    }
                    return;
                }
                _ => {}
            }
            let compare_line = options.verbose || parsed.frame.line.is_some_and(|line| line > 0);
            // The key omits the file: a fallback frame without a signature is
            // always the only alternative, and the file of a mapped frame
            // depends only on its class and the input frame.
            debug_assert!(result.iter().all(|frames| frames[0].signature.is_some()));
            let mut seen_top_frames = HashSet::new();
            let mut blocks: Vec<_> = result
                .iter()
                .filter(|frames| {
                    let top = &frames[0];
                    seen_top_frames.insert((
                        top.class,
                        top.method,
                        top.signature.is_some(),
                        top.signature.filter(|_| options.verbose),
                        top.line.filter(|_| compare_line),
                    ))
                })
                .collect();
            blocks.sort_by(|left, right| compare_frames(&self.symbols, &left[0], &right[0]));
            if blocks.len() > 1 {
                *context = RetraceContext::default();
            }
            let depth = blocks
                .iter()
                .map(|frames| frames.len())
                .max()
                .unwrap_or_default();
            let mut seen = HashSet::new();
            for index in 0..depth {
                seen.clear();
                for (alternative, frames) in blocks.iter().enumerate() {
                    if let Some(frame) = frames.get(index) {
                        let mut rendered = String::with_capacity(parsed.input.len());
                        parsed.render(&mut rendered, &self.symbols, frame, options.verbose, true);
                        let Entry::Vacant(slot) = seen.entry(rendered) else {
                            continue;
                        };
                        let line = slot.insert();
                        let line = line.get();
                        let output = lines.next_line();
                        if alternative == 0 {
                            output.push_str(line);
                        } else {
                            output.push_str(&line[..parsed.at]);
                            output.push_str("<OR> ");
                            output.push_str(&line[parsed.at..]);
                        }
                    }
                }
            }
            return;
        }

        if let Some(class) = exception_class(line) {
            let name = unqualified_class(&line[class.clone()]);
            let original = self.retrace_exception(name, context);
            let output = lines.next_line();
            output.push_str(&line[..class.end - name.len()]);
            output.push_str(original);
            output.push_str(&line[class.end..]);
            return;
        }

        // Other lines leave the context unchanged, as in R8.
        lines.next_line().push_str(line);
    }
}

/// Splits a text stack trace into lines and their `\r\n`, `\n`, or empty
/// endings, as `retrace_stack_trace` reads it.
pub(crate) fn trace_lines(trace: &str) -> impl Iterator<Item = (&str, &str)> {
    trace.split_inclusive('\n').map(|input| {
        if let Some(line) = input.strip_suffix("\r\n") {
            (line, "\r\n")
        } else if let Some(line) = input.strip_suffix('\n') {
            (line, "\n")
        } else {
            (input, "")
        }
    })
}

/// The residual class of a frame line, as `retrace_line` parses it.
pub(crate) fn frame_class(line: &str) -> Option<&str> {
    ParsedFrame::parse(line).map(|parsed| parsed.frame.class)
}

struct ParsedFrame<'a> {
    frame: Frame<'a>,
    input: &'a str,
    at: usize,
    class_start: usize,
    method_end: usize,
    location_start: usize,
    location_end: usize,
    raw_position: Option<&'a str>,
}

impl<'a> ParsedFrame<'a> {
    fn parse(input: &'a str) -> Option<Self> {
        let location_end = frame_end(input)?;
        let frame = &input[..location_end];
        frame.match_indices("at").find_map(|(at, _)| {
            if at > 0 && frame[..at].ends_with(is_word_character) {
                return None;
            }
            let after_at = &frame[at + 2..];
            let body = after_at.trim_start();
            if body.len() == after_at.len() {
                return None;
            }

            let target = body
                .split(|ch: char| ch == '(' || ch.is_whitespace())
                .next()?;
            let location = body[target.len()..].trim_start().strip_prefix('(')?;
            let dot = target.rmatch_indices('.').find_map(|(dot, _)| {
                let first = target.as_bytes().get(dot + 1)?;
                (!first.is_ascii_digit()).then_some(dot)
            })?;
            let (holder, method) = (&target[..dot], &target[dot + 1..]);
            if !valid_identifier(holder)
                || !(matches!(method, "<init>" | "<clinit>") || valid_identifier(method))
            {
                return None;
            }

            let class = unqualified_class(holder);
            let target_start = frame.len() - body.len();
            let (file, raw_position) = split_location(location);
            let line = raw_position
                .and_then(|number| number.parse::<i32>().ok())
                .map(|number| number as u32);
            Some(Self {
                frame: Frame {
                    class,
                    method,
                    file: Some(file),
                    line,
                },
                input,
                at,
                class_start: target_start + holder.len() - class.len(),
                method_end: target_start + target.len(),
                location_start: frame.len() - location.len(),
                location_end,
                raw_position,
            })
        })
    }

    fn render(
        &self,
        result: &mut String,
        symbols: &Symbols,
        frame: &FrameRef<'_>,
        verbose: bool,
        ambiguous: bool,
    ) {
        result.push_str(&self.input[..self.class_start]);
        result.push_str(frame.class);
        result.push('.');
        if let Some(signature) = frame.signature.filter(|_| verbose) {
            let signature = symbols.method(signature);
            result.push_str(signature.return_type);
            result.push(' ');
            result.push_str(signature.name);
            result.push('(');
            for (index, parameter) in signature.parameters().enumerate() {
                if index > 0 {
                    result.push(',');
                }
                result.push_str(parameter);
            }
            result.push(')');
        } else {
            result.push_str(frame.method);
        }
        result.push_str(&self.input[self.method_end..self.location_start]);
        if let Some(file) = frame.file {
            let (name, extension) = file.parts();
            result.push_str(name);
            result.push_str(extension);
        }
        if let Some(line) = frame
            .line
            .filter(|_| !ambiguous || self.frame.line.is_some() || verbose)
        {
            let _ = write!(result, ":{line}");
        } else if let Some(number) = self.raw_position.filter(|_| self.frame.line.is_none()) {
            result.push(':');
            result.push_str(number);
        }
        result.push_str(&self.input[self.location_end..]);
    }
}

fn split_location(location: &str) -> (&str, Option<&str>) {
    if let Some((file, number)) = location.rsplit_once(':') {
        if !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) {
            return (file, Some(number));
        }
    }
    (location, None)
}

fn compare_frames(symbols: &Symbols, left: &FrameRef<'_>, right: &FrameRef<'_>) -> Ordering {
    (left.class, left.method)
        .cmp(&(right.class, right.method))
        .then_with(|| compare_signatures(symbols, left.signature, right.signature))
        // All alternatives share the same input file, and resolution depends on the class.
        .then_with(|| left.line.cmp(&right.line))
}

/// Orders by return type, parameter count, then parameter types.
fn compare_signatures(
    symbols: &Symbols,
    left: Option<MethodId>,
    right: Option<MethodId>,
) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) if left != right => {
            let (left, right) = (symbols.method(left), symbols.method(right));
            left.return_type
                .cmp(right.return_type)
                .then_with(|| left.parameters().len().cmp(&right.parameters().len()))
                .then_with(|| left.parameters().cmp(right.parameters()))
        }
        (left, right) => left.is_some().cmp(&right.is_some()),
    }
}

fn frame_end(input: &str) -> Option<usize> {
    fn location_end(frame: &str) -> Option<usize> {
        frame
            .trim_end_matches(is_space_separator)
            .strip_suffix(')')
            .map(str::len)
    }

    if let Some(end) = location_end(input) {
        return Some(end);
    }
    if !input.ends_with(']') {
        return None;
    }
    // Some JVM traces append jar information such as ~[app.jar:1.0].
    input
        .rmatch_indices("~[")
        .find_map(|(index, _)| location_end(&input[..index]))
}

fn is_space_separator(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

fn is_word_character(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '\u{0300}'..='\u{036f}' | '\u{200c}' | '\u{200d}')
}

fn is_identifier_separator(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '[' | ']' | ';' | ':' | '(' | ')' | '<' | '>')
}

fn valid_identifier(name: &str) -> bool {
    name.starts_with(|ch: char| !ch.is_ascii_digit()) && !name.contains(is_identifier_separator)
}

fn unqualified_class(name: &str) -> &str {
    name.rsplit_once('/').map_or(name, |(_, class)| class)
}

fn exception_class(input: &str) -> Option<Range<usize>> {
    // Match Java Retrace's preference for a class at the start of the line.
    // Log prefixes and exception messages can also contain colons or quotes.
    fn token(input: &str) -> &str {
        input.split(is_identifier_separator).next().unwrap()
    }
    fn complete_token(input: &str) -> Option<&str> {
        let candidate = token(input);
        let suffix = &input[candidate.len()..];
        (valid_identifier(candidate) && (suffix.is_empty() || suffix.starts_with([':', ']'])))
            .then_some(candidate)
    }
    let after_prefix = |separator| {
        let suffix: &str = &input[separator + 1..];
        let trimmed = suffix.trim_start();
        if trimmed.len() == suffix.len() {
            return None;
        }
        let start = input.len() - trimmed.len();
        let name = complete_token(trimmed)?;
        Some(start..start + name.len())
    };

    let first = token(input);
    let prefix = match input.as_bytes().get(first.len()) {
        Some(b':') => first,
        _ => first.strip_suffix('"').unwrap_or_default(),
    };
    let leading = || {
        if !valid_identifier(prefix) {
            return None;
        }
        let following = after_prefix(prefix.len())?;
        Some(if prefix == "Suppressed" {
            following
        } else {
            0..prefix.len()
        })
    };
    leading()
        .or_else(|| {
            input
                .rmatch_indices([':', '"'])
                .find_map(|(separator, _)| after_prefix(separator))
        })
        .or_else(|| complete_token(input).map(|name| 0..name.len()))
        .filter(|range| &input[range.clone()] != "Suppressed")
}
