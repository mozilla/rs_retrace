// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Retrace Android JVM stack traces and look up original symbols using an R8 or
//! ProGuard mapping file.
//!
//! ```
//! use rs_retrace::Retracer;
//!
//! let retracer = Retracer::from_mapping(
//!     "com.example.Main -> a:\n    1:1:void run():42:42 -> b\n",
//! )?;
//! assert_eq!(
//!     retracer.retrace_stack_trace("    at a.b(SourceFile:1)"),
//!     "    at com.example.Main.run(Main.java:42)",
//! );
//! # Ok::<(), rs_retrace::MappingError>(())
//! ```

mod mapping;
mod stack_trace;
mod symbols;

use hashbrown::{HashMap, HashSet};
use std::borrow::Cow;
use std::io::BufRead;
use std::iter::Peekable;
use std::ops::Range;
use std::path::Path;
use std::{fs::File, io::BufReader, str::FromStr};

pub use mapping::{MappingError, MappingWarning};
pub use stack_trace::RetraceOptions;

use mapping::{
    ClassMapping, Entry, EntryMetadata, Group, Members, MethodMappings, MethodProperties,
};
use symbols::{MethodId, MethodView, Name, Symbols};

/// The residual classes whose member mappings a filtered [`Retracer`] keeps.
///
/// Loading a large mapping with a filter uses much less memory when only a
/// few classes are needed, such as the classes of the frames in one stack
/// trace. Every class keeps its original name and source file, so class and
/// type lookups and the source files of inlined frames are unaffected.
///
/// The indented member lines of other classes are skipped without being
/// checked for errors, and warnings about their metadata are not reported.
/// Class headers are still checked.
///
/// ```
/// use rs_retrace::{ClassFilter, Retracer};
///
/// let mapping = "\
/// com.example.Main -> a:
///     1:1:void run():42:42 -> b
/// com.example.Unused -> c:
///     1:1:void work():7:7 -> d
/// ";
/// let trace = "    at a.b(SourceFile:1)";
/// let filter = ClassFilter::from_stack_trace(trace);
/// assert!(filter.contains("a") && !filter.contains("c"));
///
/// let retracer = Retracer::from_mapping_with_filter(mapping, &filter)?;
/// assert_eq!(
///     retracer.retrace_stack_trace(trace),
///     "    at com.example.Main.run(Main.java:42)",
/// );
/// // Other classes keep their names, but not their members.
/// assert_eq!(retracer.retrace_class("c"), "com.example.Unused");
/// assert!(retracer.retrace_method("c", "d").is_empty());
/// # Ok::<(), rs_retrace::MappingError>(())
/// ```
#[derive(Clone, Debug, Default)]
pub struct ClassFilter {
    classes: HashSet<Box<str>>,
}

impl ClassFilter {
    /// Creates an empty filter, which keeps no member mappings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps the members of a residual class, in Java dotted form.
    pub fn insert(&mut self, class: &str) {
        self.classes.get_or_insert_with(class, |class| class.into());
    }

    /// Returns whether the members of a residual class are kept.
    pub fn contains(&self, class: &str) -> bool {
        self.classes.contains(class)
    }

    /// Returns the residual classes whose members are kept, in no particular
    /// order.
    pub fn iter(&self) -> impl Iterator<Item = &str> + '_ {
        self.classes.iter().map(Box::as_ref)
    }

    /// Keeps the classes needed to retrace a text stack trace with
    /// [`Retracer::retrace_stack_trace`].
    pub fn from_stack_trace(trace: &str) -> Self {
        stack_trace::trace_lines(trace)
            .filter_map(|(line, _)| stack_trace::frame_class(line))
            .collect()
    }

    /// Keeps the classes needed to retrace one line with
    /// [`Retracer::retrace_line`].
    pub fn add_line(&mut self, line: &str) {
        if let Some(class) = stack_trace::frame_class(line) {
            self.insert(class);
        }
    }
}

impl<S: AsRef<str>> Extend<S> for ClassFilter {
    fn extend<I: IntoIterator<Item = S>>(&mut self, classes: I) {
        for class in classes {
            self.insert(class.as_ref());
        }
    }
}

impl<S: AsRef<str>> FromIterator<S> for ClassFilter {
    fn from_iter<I: IntoIterator<Item = S>>(classes: I) -> Self {
        let mut filter = Self::new();
        filter.extend(classes);
        filter
    }
}

/// A reusable, in-memory index of an R8 or ProGuard text mapping.
#[derive(Debug)]
pub struct Retracer {
    classes: HashMap<Name, ClassMapping>,
    members: Members,
    source_files: HashMap<Name, Name>,
    warnings: Vec<MappingWarning>,
    symbols: Symbols,
    metadata: Vec<EntryMetadata>,
}

/// An original Java method signature. Types use Java names, such as `int[]`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Method {
    pub class: String,
    pub name: String,
    pub return_type: String,
    pub parameters: Vec<String>,
}

/// An original Java field signature.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Field {
    pub class: String,
    pub name: String,
    pub field_type: String,
}

/// A frame as reported by the obfuscated program.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Frame<'a> {
    pub class: &'a str,
    pub method: &'a str,
    pub file: Option<&'a str>,
    pub line: Option<u32>,
}

/// One original frame. The method signature is available when the mapping
/// identifies a method.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetracedFrame {
    pub class: String,
    pub method: String,
    pub signature: Option<Method>,
    pub file: Option<String>,
    pub line: Option<u32>,
}

/// Alternatives for one input frame. Within an alternative, frames are ordered
/// from the innermost inlined method to the outermost caller. A frame that was
/// removed by R8 metadata can produce no alternatives.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FrameResult {
    pub alternatives: Vec<Vec<RetracedFrame>>,
    /// The requested number of frames to remove, if a rewrite rule asked to
    /// remove more frames than the mapping contained.
    pub invalid_rewrite_count: Option<usize>,
}

/// State for retracing one stack trace in order. Start a new context for each
/// independent trace.
#[derive(Clone, Debug, Default)]
pub struct RetraceContext {
    exception: Option<String>,
    outline: Option<Outline>,
}

#[derive(Clone, Debug)]
struct Outline {
    position: u32,
    residual_name: String,
    residual_descriptor: Option<String>,
    method: Method,
}

impl FromStr for Retracer {
    type Err = MappingError;

    fn from_str(mapping: &str) -> Result<Self, Self::Err> {
        Self::from_mapping(mapping)
    }
}

impl Retracer {
    /// Parses a text mapping.
    pub fn from_mapping(mapping: &str) -> Result<Self, MappingError> {
        mapping::parse_str(mapping, None)
    }

    /// Parses a UTF-8 mapping from a buffered reader.
    pub fn from_reader(reader: impl BufRead) -> Result<Self, MappingError> {
        mapping::parse(reader, None)
    }

    /// Opens and parses a UTF-8 mapping file.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, MappingError> {
        Self::from_reader(BufReader::new(File::open(path)?))
    }

    /// Parses a text mapping, keeping member mappings only for the classes
    /// in `filter`. See [`ClassFilter`].
    pub fn from_mapping_with_filter(
        mapping: &str,
        filter: &ClassFilter,
    ) -> Result<Self, MappingError> {
        mapping::parse_str(mapping, Some(filter))
    }

    /// Parses a UTF-8 mapping from a buffered reader, keeping member mappings
    /// only for the classes in `filter`. See [`ClassFilter`].
    pub fn from_reader_with_filter(
        reader: impl BufRead,
        filter: &ClassFilter,
    ) -> Result<Self, MappingError> {
        mapping::parse(reader, Some(filter))
    }

    /// Opens and parses a UTF-8 mapping file, keeping member mappings only for
    /// the classes in `filter`. See [`ClassFilter`].
    pub fn from_path_with_filter(
        path: impl AsRef<Path>,
        filter: &ClassFilter,
    ) -> Result<Self, MappingError> {
        Self::from_reader_with_filter(BufReader::new(File::open(path)?), filter)
    }

    /// Returns non-fatal problems encountered while loading the mapping.
    pub fn warnings(&self) -> &[MappingWarning] {
        &self.warnings
    }

    /// Resolves an obfuscated class in Java dotted form, with identity fallback.
    pub fn retrace_class<'a>(&'a self, class: &'a str) -> &'a str {
        self.class_mapping(class)
            .map_or(class, |mapping| self.symbols.name(mapping.original))
    }

    fn method_mappings(&self, class: &ClassMapping, method: &str) -> Option<MethodMappings<'_>> {
        self.members.methods(class, self.symbols.find(method)?)
    }

    fn class_mapping(&self, class: &str) -> Option<&ClassMapping> {
        self.classes.get(&self.symbols.find(class)?)
    }

    fn entry_metadata(&self, entry: &Entry) -> Option<&EntryMetadata> {
        entry
            .metadata
            .map(|id| &self.metadata[id.get() as usize - 1])
    }

    /// Resolves a thrown exception and sets the context for the next frame.
    pub fn retrace_exception<'a>(
        &'a self,
        class: &'a str,
        context: &mut RetraceContext,
    ) -> &'a str {
        // As in R8, `throws` conditions name the residual class, as it
        // appears in the obfuscated trace.
        context.exception = Some(type_descriptor(class));
        context.outline = None;
        self.retrace_class(class)
    }

    /// Resolves a Java type, including primitives and multidimensional arrays.
    pub fn retrace_type<'a>(&'a self, ty: &'a str) -> Cow<'a, str> {
        let (base, dimensions) = split_array_type(ty);
        match self.retrace_class(base) {
            original if dimensions == 0 => Cow::Borrowed(original),
            original if original == base => Cow::Borrowed(ty),
            original => Cow::Owned(format!("{original}{}", &ty[base.len()..])),
        }
    }

    /// Returns the recorded source file for an original class.
    pub fn source_file(&self, original_class: &str) -> Option<&str> {
        self.source_file_for(self.symbols.find(original_class)?)
    }

    fn source_file_for(&self, class: Name) -> Option<&str> {
        self.source_files
            .get(&class)
            .map(|&name| self.symbols.name(name))
    }

    /// Looks up all original methods for a residual class and method name.
    pub fn retrace_method(&self, class: &str, name: &str) -> Vec<Method> {
        self.lookup_methods(class, name, None)
    }

    /// Looks up original methods with the given residual JVM descriptor.
    pub fn retrace_method_with_descriptor(
        &self,
        class: &str,
        name: &str,
        descriptor: &str,
    ) -> Vec<Method> {
        self.lookup_methods(class, name, Some(descriptor))
    }

    /// Looks up all original fields for a residual class and field name.
    pub fn retrace_field(&self, class: &str, name: &str) -> Vec<Field> {
        self.lookup_fields(class, name, None)
    }

    /// Looks up original fields with the given residual JVM field descriptor.
    pub fn retrace_field_with_descriptor(
        &self,
        class: &str,
        name: &str,
        descriptor: &str,
    ) -> Vec<Field> {
        self.lookup_fields(class, name, Some(descriptor))
    }

    fn lookup_methods(&self, class: &str, name: &str, descriptor: Option<&str>) -> Vec<Method> {
        let Some(methods) = self
            .class_mapping(class)
            .and_then(|c| self.method_mappings(c, name))
        else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut originals: Vec<_> = methods
            .outer_methods()
            .filter(|&id| seen.insert(id))
            .filter(|&id| {
                descriptor.is_none_or(|descriptor| self.matches_method(methods, id, descriptor))
            })
            .map(|id| self.symbols.method(id).to_owned())
            .collect();
        originals.sort();
        originals
    }

    fn lookup_fields(&self, class: &str, name: &str, descriptor: Option<&str>) -> Vec<Field> {
        let Some(fields) = self
            .class_mapping(class)
            .zip(self.symbols.find(name))
            .map(|(class, name)| self.members.fields(class, name))
        else {
            return Vec::new();
        };
        let mut originals: Vec<_> = fields
            .iter()
            .filter(|field| {
                descriptor.is_none_or(|descriptor| match field.residual {
                    Some(residual) => self.symbols.name(residual) == descriptor,
                    None => self
                        .descriptor_matches_type(descriptor, self.symbols.name(field.field_type)),
                })
            })
            .map(|field| Field {
                class: self.symbols.name(field.class).to_owned(),
                name: self.symbols.name(field.name).to_owned(),
                field_type: self.symbols.name(field.field_type).to_owned(),
            })
            .collect();
        originals.sort();
        originals.dedup();
        originals
    }

    /// Retraces a single frame, consuming any pending exception or outline in
    /// the context and recording an outline for the next frame when applicable.
    /// A frame that maps to no method range keeps the context unchanged, so
    /// the pending state applies to the next frame instead.
    pub fn retrace_frame(&self, frame: Frame<'_>, context: &mut RetraceContext) -> FrameResult {
        self.lookup_frame(frame, None, context)
    }

    /// Retraces a frame with a known residual JVM method descriptor.
    pub fn retrace_frame_with_descriptor(
        &self,
        frame: Frame<'_>,
        descriptor: &str,
        context: &mut RetraceContext,
    ) -> FrameResult {
        self.lookup_frame(frame, Some(descriptor), context)
    }

    fn lookup_frame(
        &self,
        frame: Frame<'_>,
        descriptor: Option<&str>,
        context: &mut RetraceContext,
    ) -> FrameResult {
        let mut result = OwnedFrames {
            result: FrameResult::default(),
            symbols: &self.symbols,
        };
        self.lookup_frame_into(frame, descriptor, context, &mut result);
        result.result
    }

    /// Retraces a frame into a reusable buffer of borrowed frames.
    fn lookup_frame_into<'a>(
        &'a self,
        frame: Frame<'a>,
        descriptor: Option<&'a str>,
        context: &mut RetraceContext,
        result: &mut impl FrameSink<'a>,
    ) {
        let previous = std::mem::take(context);
        let class = self.class_mapping(frame.class);
        let mut position = frame.line.filter(|&line| line > 0);
        // Like R8, a frame that only retraces its class keeps the context of
        // the previous line, so a pending exception or outline still applies.
        let Some(methods) = class.and_then(|c| self.method_mappings(c, frame.method)) else {
            *context = previous;
            return self.fallback_frame(frame, class, result);
        };

        let partitions = move || {
            methods.partitions().filter(move |partition| {
                descriptor.is_none_or(|descriptor| {
                    self.matches_method(
                        methods,
                        methods.outer_method(partition.end - 1),
                        descriptor,
                    )
                })
            })
        };
        let mut selected = select_groups(methods, partitions(), position);
        if let Some(rewritten) = previous
            .outline
            .as_ref()
            .and_then(|outline| self.rewrite_outline_position(outline, selected.clone()))
        {
            let mut rewritten_groups = select_groups(methods, partitions(), Some(rewritten));
            if rewritten_groups.peek().is_some() {
                position = Some(rewritten);
                selected = rewritten_groups;
            }
        }

        if selected.peek().is_none() {
            let mut matching = partitions().peekable();
            if position.is_some() || matching.peek().is_none() {
                *context = previous;
                return self.fallback_frame(frame, class, result);
            }
            let mut seen = HashSet::new();
            for partition in matching {
                let id = methods.outer_method(partition.end - 1);
                let properties = methods.properties(id);
                let original = properties.canonical.unwrap_or(id);
                if seen.insert(original) && !properties.synthesized && !properties.outline {
                    result.push([self.make_frame(original, frame, None)]);
                }
            }
        }
        for group in selected {
            let id = group.outer().method;
            let properties = methods.properties(id);
            if let Some(position) = position.or(frame.line).filter(|_| properties.outline) {
                context.outline = Some(Outline {
                    position,
                    residual_name: format!("{}{}", type_descriptor(frame.class), frame.method),
                    residual_descriptor: properties
                        .residual
                        .map(|name| self.symbols.name(name).to_owned()),
                    method: self.symbols.method(id).to_owned(),
                });
            }
            self.expand_group(
                group,
                properties,
                frame,
                position,
                previous.exception.as_deref(),
                result,
            );
        }
    }

    fn rewrite_outline_position<'a>(
        &self,
        outline: &Outline,
        groups: impl Iterator<Item = Group<'a>>,
    ) -> Option<u32> {
        groups
            .filter_map(|group| self.entry_metadata(group.outer()))
            .flat_map(|info| &info.callsites)
            .find_map(|site| {
                let position = site.position(outline.position)?;
                let Some(reference) = &site.outline else {
                    return Some(position);
                };
                let descriptor = reference.strip_prefix(&outline.residual_name)?;
                (descriptor.is_empty()
                    || self.matches_method_descriptor(
                        &outline.method.return_type,
                        outline.method.parameters.iter().map(String::as_str),
                        outline.residual_descriptor.as_deref(),
                        descriptor,
                    ))
                .then_some(position)
            })
    }

    fn fallback_frame<'a>(
        &'a self,
        frame: Frame<'a>,
        class: Option<&ClassMapping>,
        result: &mut impl FrameSink<'a>,
    ) {
        let (original, source) = match class {
            Some(class) => (
                self.symbols.name(class.original),
                self.source_file_for(class.original),
            ),
            None => (frame.class, self.source_file(frame.class)),
        };
        result.push([FrameRef {
            class: original,
            method: frame.method,
            signature: None,
            file: resolve_file(original, source, frame.file, class.is_some()),
            line: frame.line.filter(|&line| line > 0),
        }]);
    }

    fn expand_group<'a>(
        &'a self,
        group: Group<'a>,
        properties: &MethodProperties,
        frame: Frame<'a>,
        position: Option<u32>,
        exception: Option<&str>,
        result: &mut impl FrameSink<'a>,
    ) {
        let mut remove = group
            .entries
            .iter()
            .filter_map(|entry| self.entry_metadata(entry))
            .flat_map(|info| &info.rewrites)
            .filter(|rule| {
                rule.exceptions
                    .iter()
                    .all(|&expected| Some(self.symbols.name(expected)) == exception)
            })
            .fold(0usize, |total, rule| total.saturating_add(rule.remove));
        if remove > group.entries.len() {
            result.set_invalid_rewrite_count(remove);
            remove = 0;
        }
        let end = group.entries.len() - usize::from(properties.synthesized || properties.outline);
        let Some(entries) = group
            .entries
            .get(remove..end)
            .filter(|entries| !entries.is_empty())
        else {
            return;
        };

        let make_frames = |inner_position: Option<u32>| {
            entries.iter().enumerate().map(move |(index, entry)| {
                let line = inner_position
                    .filter(|_| index == 0)
                    .or_else(|| entry.original_line(group.residual, position));
                self.make_frame(entry.method, frame, line)
            })
        };
        let unmatched_positions = entries[0].original.filter(|range| {
            remove == 0
                && range.first() != range.last
                && group
                    .residual
                    .is_none_or(|residual| range.span() != residual.span())
        });
        if let Some(range) = unmatched_positions {
            for line in range.first()..=range.last {
                result.push(make_frames(Some(line)));
            }
        } else {
            result.push(make_frames(None));
        }
    }

    fn make_frame<'a>(&'a self, id: MethodId, frame: Frame<'a>, line: Option<u32>) -> FrameRef<'a> {
        let method = self.symbols.method(id);
        let class = method.class_name();
        FrameRef {
            class,
            method: method.name,
            signature: Some(id),
            file: resolve_file(class, self.source_file_for(method.class), frame.file, true),
            line: line.filter(|&line| line > 0),
        }
    }

    fn matches_method(&self, methods: MethodMappings<'_>, id: MethodId, descriptor: &str) -> bool {
        let method = self.symbols.method(id);
        self.matches_method_descriptor(
            method.return_type,
            method.parameters(),
            methods
                .properties(id)
                .residual
                .map(|residual| self.symbols.name(residual)),
            descriptor,
        )
    }

    fn matches_method_descriptor<'a>(
        &self,
        return_type: &str,
        mut parameters: impl Iterator<Item = &'a str>,
        residual: Option<&str>,
        descriptor: &str,
    ) -> bool {
        if let Some(residual) = residual {
            return residual == descriptor;
        }
        let Some((args, result)) = descriptor
            .strip_prefix('(')
            .and_then(|signature| signature.split_once(')'))
        else {
            return false;
        };
        let mut descriptors = Descriptors(args);
        parameters.all(|ty| {
            descriptors
                .next()
                .is_some_and(|descriptor| self.descriptor_matches_type(descriptor, ty))
        }) && descriptors.0.is_empty()
            && self.descriptor_matches_type(result, return_type)
    }

    fn descriptor_matches_type(&self, descriptor: &str, ty: &str) -> bool {
        if descriptor == type_descriptor(ty) {
            return true;
        }
        let (base, dimensions) = split_array_type(ty);
        let mut descriptor_base = descriptor;
        for _ in 0..dimensions {
            let Some(remainder) = descriptor_base.strip_prefix('[') else {
                return false;
            };
            descriptor_base = remainder;
        }
        descriptor_base
            .strip_prefix('L')
            .and_then(|class| class.strip_suffix(';'))
            .is_some_and(|class| self.retrace_class(&class.replace('/', ".")) == base)
    }
}

fn resolve_file<'a>(
    class: &'a str,
    source: Option<&'a str>,
    file: Option<&'a str>,
    known: bool,
) -> Option<SourceFile<'a>> {
    if let Some(source) = source {
        return Some(SourceFile::Recorded(source));
    }
    if !known || file == Some("Native Method") {
        return file.map(SourceFile::Recorded);
    }
    let simple = class.rsplit('.').next().unwrap_or(class);
    let outer = simple.split('$').next().unwrap_or(simple);
    let kotlin_name = outer.strip_suffix("Kt");
    let extension = file.and_then(|name| name.rsplit_once('.').map(|(_, extension)| extension));
    Some(
        if extension == Some("kt") || (extension.is_none() && kotlin_name.is_some()) {
            SourceFile::Kotlin(kotlin_name.unwrap_or(outer))
        } else {
            SourceFile::Java(outer)
        },
    )
}

#[derive(Clone, Copy, Debug)]
enum SourceFile<'a> {
    Recorded(&'a str),
    Java(&'a str),
    Kotlin(&'a str),
}

impl<'a> SourceFile<'a> {
    fn parts(self) -> (&'a str, &'static str) {
        match self {
            Self::Recorded(name) => (name, ""),
            Self::Java(name) => (name, ".java"),
            Self::Kotlin(name) => (name, ".kt"),
        }
    }

    fn into_owned(self) -> String {
        let (name, extension) = self.parts();
        let mut file = String::with_capacity(name.len() + extension.len());
        file.push_str(name);
        file.push_str(extension);
        file
    }
}

/// A retraced frame that borrows from the mapping and the input frame.
#[derive(Debug)]
pub(crate) struct FrameRef<'a> {
    pub class: &'a str,
    pub method: &'a str,
    pub signature: Option<MethodId>,
    file: Option<SourceFile<'a>>,
    pub line: Option<u32>,
}

/// Alternatives for one frame, stored contiguously so the buffer can be reused.
#[derive(Debug, Default)]
pub(crate) struct Alternatives<'a> {
    frames: Vec<FrameRef<'a>>,
    ends: Vec<usize>,
}

/// Receives the alternatives found for a frame.
trait FrameSink<'a> {
    fn push(&mut self, frames: impl IntoIterator<Item = FrameRef<'a>>);
    fn set_invalid_rewrite_count(&mut self, count: usize);
}

impl<'a> FrameSink<'a> for Alternatives<'a> {
    fn push(&mut self, frames: impl IntoIterator<Item = FrameRef<'a>>) {
        self.frames.extend(frames);
        self.ends.push(self.frames.len());
    }

    // The text output does not report invalid rewrite rules.
    fn set_invalid_rewrite_count(&mut self, _count: usize) {}
}

impl<'a> Alternatives<'a> {
    fn clear(&mut self) {
        self.frames.clear();
        self.ends.clear();
    }

    pub fn iter(&self) -> impl Iterator<Item = &[FrameRef<'a>]> + '_ {
        let mut start = 0;
        self.ends
            .iter()
            .map(move |&end| &self.frames[std::mem::replace(&mut start, end)..end])
    }
}

/// Builds the public, owned result directly.
struct OwnedFrames<'s> {
    result: FrameResult,
    symbols: &'s Symbols,
}

impl<'a> FrameSink<'a> for OwnedFrames<'_> {
    fn push(&mut self, frames: impl IntoIterator<Item = FrameRef<'a>>) {
        let frames = frames.into_iter().map(|frame| RetracedFrame {
            class: frame.class.to_owned(),
            method: frame.method.to_owned(),
            signature: frame.signature.map(|id| self.symbols.method(id).to_owned()),
            file: frame.file.map(SourceFile::into_owned),
            line: frame.line,
        });
        self.result.alternatives.push(frames.collect());
    }

    fn set_invalid_rewrite_count(&mut self, count: usize) {
        self.result.invalid_rewrite_count = Some(count);
    }
}

fn select_groups<'a>(
    methods: MethodMappings<'a>,
    partitions: impl Iterator<Item = Range<usize>> + Clone + 'a,
    position: Option<u32>,
) -> Peekable<impl Iterator<Item = Group<'a>> + Clone + 'a> {
    let line = position.unwrap_or(0);
    let mut selected = partitions
        .clone()
        .filter_map(move |partition| {
            methods
                .first_at_position(partition.clone(), line)
                .or_else(|| {
                    if position.is_none() {
                        methods.unpositioned(partition).next()
                    } else {
                        None
                    }
                })
        })
        .peekable();
    // A supplied position falls back to unpositioned ranges only if no partition matched.
    let use_fallback = position.is_some() && selected.peek().is_none();
    let mut fallback = partitions.flat_map(move |partition| methods.unpositioned(partition));
    std::iter::from_fn(move || {
        if use_fallback {
            fallback.next()
        } else {
            selected.next()
        }
    })
    .peekable()
}

fn split_array_type(mut ty: &str) -> (&str, usize) {
    let mut dimensions = 0;
    while let Some(element) = ty.strip_suffix("[]") {
        ty = element;
        dimensions += 1;
    }
    (ty, dimensions)
}

fn type_descriptor(ty: &str) -> String {
    let mut descriptor = String::new();
    append_type_descriptor(&mut descriptor, ty);
    descriptor
}

fn append_type_descriptor(descriptor: &mut String, ty: &str) {
    let (base, dimensions) = split_array_type(ty);
    for _ in 0..dimensions {
        descriptor.push('[');
    }
    let primitive = match base {
        "boolean" => 'Z',
        "byte" => 'B',
        "char" => 'C',
        "short" => 'S',
        "int" => 'I',
        "long" => 'J',
        "float" => 'F',
        "double" => 'D',
        "void" => 'V',
        class => {
            descriptor.reserve(class.len() + 2);
            descriptor.push('L');
            let mut parts = class.split('.');
            descriptor.push_str(parts.next().unwrap());
            for part in parts {
                descriptor.push('/');
                descriptor.push_str(part);
            }
            descriptor.push(';');
            return;
        }
    };
    descriptor.push(primitive);
}

fn method_descriptor(method: MethodView<'_>) -> String {
    let mut descriptor = String::from("(");
    for parameter in method.parameters() {
        append_type_descriptor(&mut descriptor, parameter);
    }
    descriptor.push(')');
    append_type_descriptor(&mut descriptor, method.return_type);
    descriptor
}

struct Descriptors<'a>(&'a str);

impl<'a> Iterator for Descriptors<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        let base = self.0.trim_start_matches('[');
        let length = match base.as_bytes().first()? {
            b'L' => base.find(';')? + 1,
            b'Z' | b'B' | b'C' | b'S' | b'I' | b'J' | b'F' | b'D' => 1,
            _ => return None,
        };
        let (descriptor, remainder) = self.0.split_at(self.0.len() - base.len() + length);
        self.0 = remainder;
        Some(descriptor)
    }
}
