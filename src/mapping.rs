// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::borrow::Cow;
use std::fmt;
use std::io::{self, BufRead};
use std::num::NonZeroU32;
use std::ops::Range;

use hashbrown::{hash_map::Entry as MapEntry, HashMap};
use serde_json::Value;

use crate::symbols::{MethodId, Name, SymbolBuilder};
use crate::{method_descriptor, ClassFilter, Retracer};

const MAPPING_VERSION_ID: &str = "com.android.tools.r8.mapping";

/// A fatal error opening, reading, or parsing a mapping file.
#[derive(Debug)]
pub enum MappingError {
    Io(io::Error),
    Syntax { line: usize, message: &'static str },
}

impl From<io::Error> for MappingError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl fmt::Display for MappingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "{error}"),
            Self::Syntax { line, message } => write!(formatter, "mapping line {line}: {message}"),
        }
    }
}

impl std::error::Error for MappingError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Syntax { .. } => None,
        }
    }
}

/// A non-fatal problem encountered while reading mapping metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MappingWarning {
    pub line: usize,
    pub message: String,
}

#[derive(Debug)]
pub(crate) struct ClassMapping {
    pub original: Name,
    methods: Range<u32>,
    fields: Range<u32>,
}

/// Member mappings for all classes. Each class owns a contiguous run of
/// method records and fields, sorted by residual name.
#[derive(Debug, Default)]
pub(crate) struct Members {
    methods: Vec<MethodRecord>,
    ranges: Vec<ResidualRange>,
    frames: Vec<Entry>,
    extras: Vec<MethodExtra>,
    fields: Vec<FieldMapping>,
}

#[derive(Debug)]
struct MethodRecord {
    name: Name,
    ranges: Range<u32>,
    frames_start: u32,
    extra: Option<NonZeroU32>,
    unordered_ranges: bool,
    has_unpositioned: bool,
}

/// Data that only methods with overloads or R8 metadata need.
#[derive(Debug)]
struct MethodExtra {
    partition_ends: Box<[u32]>,
    // Sorted by method.
    properties: Box<[(MethodId, MethodProperties)]>,
}

#[derive(Debug)]
struct ResidualRange {
    lines: Option<LineRange>,
    // Relative to the method's first frame.
    frames_end: u32,
}

/// The mappings for one residual method name in a class.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MethodMappings<'a> {
    ranges: &'a [ResidualRange],
    frames: &'a [Entry],
    partition_ends: &'a [u32],
    properties: &'a [(MethodId, MethodProperties)],
    unordered_ranges: bool,
    has_unpositioned: bool,
}

fn as_range(range: &Range<u32>) -> Range<usize> {
    range.start as usize..range.end as usize
}

impl Members {
    pub fn methods(&self, class: &ClassMapping, name: Name) -> Option<MethodMappings<'_>> {
        let records = &self.methods[as_range(&class.methods)];
        let record = &records[records
            .binary_search_by_key(&name, |record| record.name)
            .ok()?];
        let ranges = &self.ranges[as_range(&record.ranges)];
        let frames_start = record.frames_start as usize;
        let frames_end = frames_start + ranges.last().map_or(0, |range| range.frames_end as usize);
        let (partition_ends, properties) = match record.extra {
            Some(id) => {
                let extra = &self.extras[id.get() as usize - 1];
                (&*extra.partition_ends, &*extra.properties)
            }
            None => (&[][..], &[][..]),
        };
        Some(MethodMappings {
            ranges,
            frames: &self.frames[frames_start..frames_end],
            partition_ends,
            properties,
            unordered_ranges: record.unordered_ranges,
            has_unpositioned: record.has_unpositioned,
        })
    }

    pub fn fields(&self, class: &ClassMapping, name: Name) -> &[FieldMapping] {
        let fields = &self.fields[as_range(&class.fields)];
        let start = fields.partition_point(|field| field.renamed < name);
        let length = fields[start..].partition_point(|field| field.renamed == name);
        &fields[start..start + length]
    }

    /// Appends the members of one residual method name, in mapping order.
    fn push_method(
        &mut self,
        name: Name,
        members: impl Iterator<Item = (Option<LineRange>, Entry)>,
        metadata: &[ParsedMetadata],
        symbols: &SymbolBuilder,
    ) {
        let ranges_start = self.ranges.len();
        let frames_start = self.frames.len();
        let (mut unordered_ranges, mut has_unpositioned) = (false, false);
        for (residual, frame) in members {
            self.frames.push(frame);
            let frames_end = to_u32(self.frames.len() - frames_start);
            match (residual, self.ranges[ranges_start..].last_mut()) {
                (Some(lines), Some(previous)) if previous.lines == Some(lines) => {
                    previous.frames_end = frames_end;
                    continue;
                }
                (Some(lines), Some(previous)) => {
                    unordered_ranges |= previous
                        .lines
                        .is_some_and(|previous| previous.last >= lines.first());
                }
                (None, _) => has_unpositioned = true,
                _ => {}
            }
            self.ranges.push(ResidualRange {
                lines: residual,
                frames_end,
            });
        }

        let extra = MethodExtra::build(
            &self.ranges[ranges_start..],
            &self.frames[frames_start..],
            metadata,
            symbols,
        )
        .map(|extra| {
            self.extras.push(extra);
            NonZeroU32::new(to_u32(self.extras.len())).unwrap()
        });
        self.methods.push(MethodRecord {
            name,
            ranges: to_u32(ranges_start)..to_u32(self.ranges.len()),
            frames_start: to_u32(frames_start),
            extra,
            unordered_ranges,
            has_unpositioned,
        });
    }

    fn shrink_to_fit(&mut self) {
        self.methods.shrink_to_fit();
        self.ranges.shrink_to_fit();
        self.frames.shrink_to_fit();
        self.extras.shrink_to_fit();
        self.fields.shrink_to_fit();
    }
}

fn to_u32(value: usize) -> u32 {
    value.try_into().expect("mapping is too large")
}

impl<'a> MethodMappings<'a> {
    pub fn first_at_position(&self, partition: Range<usize>, line: u32) -> Option<Group<'a>> {
        let start = partition.start;
        let ranges = &self.ranges[partition];
        let index = if !self.unordered_ranges && !self.has_unpositioned && ranges.len() > 8 {
            let index = ranges.partition_point(|range| range.lines.unwrap().last < line);
            let range = ranges.get(index)?.lines.unwrap();
            range.contains(line).then_some(index)
        } else {
            ranges
                .iter()
                .position(|range| range.lines.is_some_and(|range| range.contains(line)))
        };
        index.map(|index| self.group(start + index))
    }

    pub fn unpositioned(self, partition: Range<usize>) -> impl Iterator<Item = Group<'a>> + Clone {
        let partition = if self.has_unpositioned {
            partition
        } else {
            0..0
        };
        partition
            .filter(move |&index| self.ranges[index].lines.is_none())
            .map(move |index| self.group(index))
    }

    fn group(&self, index: usize) -> Group<'a> {
        let start = if index == 0 {
            0
        } else {
            self.ranges[index - 1].frames_end as usize
        };
        let range = &self.ranges[index];
        Group {
            residual: range.lines,
            entries: &self.frames[start..range.frames_end as usize],
        }
    }

    pub fn outer_method(&self, index: usize) -> MethodId {
        self.frames[self.ranges[index].frames_end as usize - 1].method
    }

    pub fn outer_methods(self) -> impl Iterator<Item = MethodId> + 'a {
        (0..self.ranges.len()).map(move |index| self.outer_method(index))
    }

    pub fn partitions(self) -> impl Iterator<Item = Range<usize>> + Clone + 'a {
        let mut start = 0;
        self.partition_ends
            .iter()
            .map(|&end| end as usize)
            .chain(std::iter::once(self.ranges.len()))
            .map(move |end| std::mem::replace(&mut start, end)..end)
    }

    pub fn properties(&self, id: MethodId) -> &'a MethodProperties {
        static DEFAULT: MethodProperties = MethodProperties {
            synthesized: false,
            outline: false,
            residual: None,
            canonical: None,
        };
        match self.properties.binary_search_by_key(&id, |&(id, _)| id) {
            Ok(index) => &self.properties[index].1,
            Err(_) => &DEFAULT,
        }
    }
}

impl MethodExtra {
    fn build(
        ranges: &[ResidualRange],
        frames: &[Entry],
        metadata: &[ParsedMetadata],
        symbols: &SymbolBuilder,
    ) -> Option<Self> {
        let outer_entries = ranges
            .iter()
            .map(|range| &frames[range.frames_end as usize - 1]);
        let first = outer_entries.clone().next()?.method;
        let last = frames.last().unwrap().method;
        let mut previous = first;
        let mut mixed = false;
        let mut partition_ends = Vec::new();
        let mut properties = HashMap::<_, MethodProperties>::new();
        for (index, outer) in outer_entries.clone().enumerate() {
            if outer.method != previous {
                mixed = true;
                if first != last {
                    partition_ends.push(to_u32(index));
                }
                previous = outer.method;
            }
            if let Some(id) = outer.metadata {
                let parsed = metadata[id.get() as usize - 1].properties;
                if parsed.synthesized || parsed.outline || parsed.residual.is_some() {
                    let method = properties.entry(outer.method).or_default();
                    method.synthesized |= parsed.synthesized;
                    method.outline |= parsed.outline;
                    method.residual = method.residual.or(parsed.residual);
                }
            }
        }
        if mixed {
            merge_aliases(
                outer_entries.map(|entry| entry.method),
                &mut properties,
                symbols,
            );
        }
        if partition_ends.is_empty() && properties.is_empty() {
            return None;
        }
        let mut properties: Box<[_]> = properties.into_iter().collect();
        properties.sort_unstable_by_key(|&(id, _)| id);
        Some(Self {
            partition_ends: partition_ends.into(),
            properties,
        })
    }
}

fn merge_aliases(
    methods: impl Iterator<Item = MethodId>,
    properties: &mut HashMap<MethodId, MethodProperties>,
    symbols: &SymbolBuilder,
) {
    // A synthesized wrapper and the original method can share the same
    // residual signature. Keep their naming and metadata consistent.
    let mut canonical_by_method = HashMap::new();
    let mut canonical_by_descriptor = HashMap::new();
    for method in methods {
        let MapEntry::Vacant(slot) = canonical_by_method.entry(method) else {
            continue;
        };
        let info = properties.get(&method).copied().unwrap_or_default();
        let descriptor = match info.residual {
            Some(residual) => Cow::Borrowed(symbols.name(residual)),
            None => Cow::Owned(method_descriptor(symbols.method(method))),
        };
        let canonical = *canonical_by_descriptor.entry(descriptor).or_insert(method);
        slot.insert(canonical);
        if canonical != method && (info.synthesized || info.outline) {
            let canonical = properties.entry(canonical).or_default();
            canonical.synthesized |= info.synthesized;
            canonical.outline |= info.outline;
        }
    }
    for (method, canonical) in canonical_by_method {
        if method != canonical {
            let original = properties.get(&canonical).copied().unwrap_or_default();
            let alias = properties.entry(method).or_default();
            alias.canonical = Some(canonical);
            alias.synthesized = original.synthesized;
            alias.outline = original.outline;
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MethodProperties {
    pub synthesized: bool,
    pub outline: bool,
    pub residual: Option<Name>,
    pub canonical: Option<MethodId>,
}

#[derive(Debug)]
pub(crate) struct FieldMapping {
    renamed: Name,
    pub class: Name,
    pub name: Name,
    pub field_type: Name,
    pub residual: Option<Name>,
}

#[derive(Clone, Copy)]
pub(crate) struct Group<'a> {
    pub residual: Option<LineRange>,
    pub entries: &'a [Entry],
}

impl Group<'_> {
    pub fn outer(&self) -> &Entry {
        self.entries.last().expect("groups contain a method")
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    pub method: MethodId,
    pub original: Option<LineRange>,
    pub metadata: Option<NonZeroU32>,
}

/// Frame rewrite and outline data, kept for the few entries that have it.
#[derive(Debug)]
pub(crate) struct EntryMetadata {
    pub rewrites: Box<[Rewrite]>,
    pub callsites: Box<[Callsite]>,
}

/// Entry metadata while parsing. Properties move to the method tables.
#[derive(Debug, Default)]
struct ParsedMetadata {
    properties: MethodProperties,
    rewrites: Vec<Rewrite>,
    callsites: Vec<Callsite>,
}

impl Entry {
    pub fn original_line(&self, residual: Option<LineRange>, position: Option<u32>) -> Option<u32> {
        match (self.original, residual, position) {
            (Some(original), Some(residual), Some(position))
                if original.first() != original.last =>
            {
                original.first().checked_add(position - residual.first())
            }
            (Some(original), _, _) => Some(original.first()),
            (None, Some(residual), None) => Some(residual.first()),
            (None, _, position) => position,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct LineRange {
    // When absent, the optional range uses zero in this field.
    first_plus_one: NonZeroU32,
    pub last: u32,
}

impl LineRange {
    pub fn first(self) -> u32 {
        self.first_plus_one.get() - 1
    }

    pub fn contains(self, position: u32) -> bool {
        (self.first()..=self.last).contains(&position)
    }

    pub fn span(self) -> u32 {
        self.last - self.first() + 1
    }
}

#[derive(Debug)]
pub(crate) struct Rewrite {
    pub exceptions: Box<[Name]>,
    pub remove: usize,
}

#[derive(Debug)]
pub(crate) struct Callsite {
    // Sorted by the outline position.
    positions: Box<[(u32, u32)]>,
    pub outline: Option<String>,
}

impl Callsite {
    pub fn position(&self, outline_position: u32) -> Option<u32> {
        let index = self
            .positions
            .binary_search_by_key(&outline_position, |&(from, _)| from)
            .ok()?;
        Some(self.positions[index].1)
    }
}

enum Member {
    Method(Option<LineRange>, Entry),
    Field(FieldMapping),
}

enum Target {
    Class,
    Method,
    Field,
}

#[derive(Default)]
struct Parser<'f> {
    // Classes outside the filter keep their name and source file only.
    filter: Option<&'f ClassFilter>,
    skipping: bool,
    classes: HashMap<Name, ClassMapping>,
    source_files: HashMap<Name, Name>,
    warnings: Vec<MappingWarning>,
    symbols: SymbolBuilder,
    metadata: Vec<ParsedMetadata>,
    members: Members,
    // The renamed and original names of the class being read.
    current: Option<(Name, Name)>,
    // Members of the current class, in mapping order.
    methods: Vec<(Name, Option<LineRange>, Entry)>,
    fields: Vec<FieldMapping>,
    target: Option<Target>,
    version: (u32, u32),
}

pub(crate) fn parse(
    mut reader: impl BufRead,
    filter: Option<&ClassFilter>,
) -> Result<Retracer, MappingError> {
    let mut parser = Parser {
        filter,
        ..Parser::default()
    };
    let mut buffer = Vec::new();
    let mut number = 0;
    loop {
        buffer.clear();
        // Like `read_line`, with a SIMD search for the line end.
        loop {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                break;
            }
            let newline = memchr::memchr(b'\n', available);
            let length = newline.map_or(available.len(), |end| end + 1);
            buffer.extend_from_slice(&available[..length]);
            reader.consume(length);
            if newline.is_some() {
                break;
            }
        }
        if buffer.is_empty() {
            break;
        }
        number += 1;
        let line = std::str::from_utf8(&buffer)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        parser.line(line, number)?;
    }
    Ok(parser.finish())
}

pub(crate) fn parse_str(
    mapping: &str,
    filter: Option<&ClassFilter>,
) -> Result<Retracer, MappingError> {
    let mut parser = Parser {
        filter,
        ..Parser::default()
    };
    let mut start = 0;
    let ends = memchr::memchr_iter(b'\n', mapping.as_bytes()).map(|end| end + 1);
    for (index, end) in ends.chain(std::iter::once(mapping.len())).enumerate() {
        if start == end {
            break;
        }
        parser.line(&mapping[start..end], index + 1)?;
        start = end;
    }
    Ok(parser.finish())
}

impl Parser<'_> {
    fn line(&mut self, line: &str, number: usize) -> Result<(), MappingError> {
        // R8 and ProGuard indent members and start class headers at column 0.
        let indented = line.as_bytes().first().is_some_and(|&b| is_ascii_space(b));
        let mut line = trim(line);
        if number == 1 {
            line = line.trim_start_matches('\u{feff}').trim_start();
        }
        if let Some(comment) = line.strip_prefix('#') {
            self.comment(trim(comment), number);
        } else if !line.is_empty() {
            self.mapping_line(line, indented)
                .map_err(|message| MappingError::Syntax {
                    line: number,
                    message,
                })?;
        }
        Ok(())
    }

    fn finish(mut self) -> Retracer {
        self.finish_class();
        let metadata = self.finish_metadata();
        self.members.shrink_to_fit();
        self.classes.shrink_to_fit();
        self.source_files.shrink_to_fit();
        Retracer {
            classes: self.classes,
            members: self.members,
            source_files: self.source_files,
            warnings: self.warnings,
            symbols: self.symbols.finish(),
            metadata,
        }
    }

    fn finish_class(&mut self) {
        self.skipping = false;
        let Some((renamed, original)) = self.current.take() else {
            return;
        };
        // A stable sort keeps the mapping order within each name.
        self.methods.sort_by_key(|&(name, ..)| name);
        let methods_start = to_u32(self.members.methods.len());
        for group in self.methods.chunk_by(|left, right| left.0 == right.0) {
            self.members.push_method(
                group[0].0,
                group.iter().map(|&(_, residual, entry)| (residual, entry)),
                &self.metadata,
                &self.symbols,
            );
        }
        self.methods.clear();
        let methods = methods_start..to_u32(self.members.methods.len());

        self.fields.sort_by_key(|field| field.renamed);
        let fields_start = to_u32(self.members.fields.len());
        self.members.fields.append(&mut self.fields);
        let fields = fields_start..to_u32(self.members.fields.len());
        self.classes.insert(
            renamed,
            ClassMapping {
                original,
                methods,
                fields,
            },
        );
    }

    /// Keeps only the metadata used during retracing and renumbers entries.
    fn finish_metadata(&mut self) -> Vec<EntryMetadata> {
        if self.metadata.is_empty() {
            return Vec::new();
        }
        let mut ids = Vec::with_capacity(self.metadata.len());
        let mut kept = Vec::new();
        for parsed in self.metadata.drain(..) {
            if parsed.rewrites.is_empty() && parsed.callsites.is_empty() {
                ids.push(None);
            } else {
                kept.push(EntryMetadata {
                    rewrites: parsed.rewrites.into(),
                    callsites: parsed.callsites.into(),
                });
                ids.push(NonZeroU32::new(to_u32(kept.len())));
            }
        }
        for entry in &mut self.members.frames {
            if let Some(id) = entry.metadata {
                entry.metadata = ids[id.get() as usize - 1];
            }
        }
        kept
    }

    fn mapping_line(&mut self, line: &str, indented: bool) -> Result<(), &'static str> {
        let skip_indented = self.skipping && indented;
        if self.skipping {
            self.target = None;
            // Class headers end in a colon. Skip indented members without
            // looking for a mapping arrow.
            if skip_indented && !line.ends_with(':') {
                return Ok(());
            }
        }
        let Some(arrow) = memchr::memmem::rfind(line.as_bytes(), b"->") else {
            return if skip_indented {
                Ok(())
            } else {
                Err("expected a mapping arrow")
            };
        };
        let (original, renamed) = (trim(&line[..arrow]), trim(&line[arrow + 2..]));
        if let Some(renamed) = renamed.strip_suffix(':') {
            let renamed = trim(renamed);
            if is_name(original) && is_name(renamed) {
                self.finish_class();
                self.skipping = self.filter.is_some_and(|filter| !filter.contains(renamed));
                self.current = Some((self.symbols.intern(renamed), self.symbols.intern(original)));
                self.target = Some(Target::Class);
                return Ok(());
            }
            // An indented declaration with a type and a name can be a
            // member with a stray colon.
            if !(skip_indented && contains_whitespace(original)) {
                return Err("invalid class mapping");
            }
        }
        if self.skipping {
            return Ok(());
        }
        if !is_name(renamed) {
            return Err("invalid residual member name");
        }
        let (_, class) = self.current.ok_or("member mapping precedes its class")?;
        let renamed = self.symbols.intern(renamed);
        match parse_member(&mut self.symbols, class, renamed, original)? {
            Member::Method(residual, entry) => {
                self.methods.push((renamed, residual, entry));
                self.target = Some(Target::Method);
            }
            Member::Field(field) => {
                self.fields.push(field);
                self.target = Some(Target::Field);
            }
        }
        Ok(())
    }

    fn comment(&mut self, comment: &str, line: usize) {
        if !comment.starts_with('{') {
            return;
        }
        // Outside its class line, a filtered-out class only needs the mapping
        // header. Without a backslash, no escape can spell its ID differently.
        let skipped_member = self.skipping && !matches!(self.target, Some(Target::Class));
        if skipped_member
            && memchr::memchr(b'\\', comment.as_bytes()).is_none()
            && memchr::memmem::find(comment.as_bytes(), MAPPING_VERSION_ID.as_bytes()).is_none()
        {
            return;
        }
        let Some(value) = parse_metadata(comment) else {
            // Metadata of filtered-out members is not validated.
            if !skipped_member {
                self.warn(line, "invalid mapping metadata");
            }
            return;
        };
        let Some(id) = value["id"].as_str() else {
            return;
        };
        if id == MAPPING_VERSION_ID {
            let version = value["version"].as_str().unwrap_or_default();
            self.version = if version == "experimental" {
                (u32::MAX, 0)
            } else {
                version
                    .split_once('.')
                    .and_then(|(major, minor)| Some((major.parse().ok()?, minor.parse().ok()?)))
                    .unwrap_or_default()
            };
            if self.version == (0, 0) || self.version > (2, 4) {
                self.warn(line, format!("unrecognized mapping version {version:?}"));
            }
            self.finish_class();
            return;
        }

        let Some((_, original)) = self.current else {
            return;
        };
        match &self.target {
            Some(Target::Class) if id == "sourceFile" => {
                if let Some(file) = value["fileName"].as_str() {
                    self.source_files
                        .entry(original)
                        .or_insert_with(|| self.symbols.intern(file));
                }
            }
            Some(Target::Method) => {
                let (_, _, entry) = self.methods.last_mut().unwrap();
                // Most entries have no metadata. Keep it out of the frame table.
                let metadata = match id {
                    "com.android.tools.r8.synthesized" if self.version >= (1, 0) => {
                        metadata_for(entry, &mut self.metadata)
                            .properties
                            .synthesized = true;
                        true
                    }
                    "com.android.tools.r8.outline" if self.version >= (2, 0) => {
                        metadata_for(entry, &mut self.metadata).properties.outline = true;
                        true
                    }
                    "com.android.tools.r8.outlineCallsite" if self.version >= (2, 0) => {
                        parse_callsite(&value)
                            .map(|site| {
                                metadata_for(entry, &mut self.metadata).callsites.push(site)
                            })
                            .is_some()
                    }
                    "com.android.tools.r8.rewriteFrame" if self.version >= (2, 0) => {
                        parse_rewrite(&value, &mut self.symbols)
                            .map(|rule| metadata_for(entry, &mut self.metadata).rewrites.push(rule))
                            .is_some()
                    }
                    "com.android.tools.r8.residualsignature" if self.version >= (2, 2) => value
                        ["signature"]
                        .as_str()
                        .filter(|s| s.starts_with('('))
                        .map(|signature| {
                            metadata_for(entry, &mut self.metadata).properties.residual =
                                Some(self.symbols.intern(signature));
                        })
                        .is_some(),
                    _ => true,
                };
                if !metadata {
                    self.warn(line, format!("invalid {id} metadata"));
                }
            }
            Some(Target::Field)
                if id == "com.android.tools.r8.residualsignature" && self.version >= (2, 2) =>
            {
                if let Some(signature) = value["signature"]
                    .as_str()
                    .filter(|s| !s.starts_with('(') && !s.is_empty())
                {
                    self.fields.last_mut().unwrap().residual = Some(self.symbols.intern(signature));
                } else {
                    self.warn(line, "invalid residual field signature");
                }
            }
            _ => {}
        }
    }

    fn warn(&mut self, line: usize, message: impl Into<String>) {
        self.warnings.push(MappingWarning {
            line,
            message: message.into(),
        });
    }
}

fn metadata_for<'a>(
    entry: &mut Entry,
    metadata: &'a mut Vec<ParsedMetadata>,
) -> &'a mut ParsedMetadata {
    let id = entry.metadata.get_or_insert_with(|| {
        metadata.push(ParsedMetadata::default());
        NonZeroU32::new(
            metadata
                .len()
                .try_into()
                .expect("too many metadata entries"),
        )
        .unwrap()
    });
    &mut metadata[id.get() as usize - 1]
}

fn parse_member(
    symbols: &mut SymbolBuilder,
    class: Name,
    renamed: Name,
    original: &str,
) -> Result<Member, &'static str> {
    let digits = original.bytes().take_while(u8::is_ascii_digit).count();
    let (prefix, rest) = original.split_at(digits);
    let (residual, signature) = match rest.trim_start().strip_prefix(':') {
        Some(rest) if !prefix.is_empty() => {
            let (last, signature) =
                split_byte(rest, b':').ok_or("expected member after residual range")?;
            (Some(range(prefix, last)?), signature.trim_start())
        }
        _ => (None, original),
    };

    let (ty, declaration) = signature
        .split_once(char::is_whitespace)
        .ok_or("expected member type and name")?;
    let declaration = declaration.trim_start();
    if let Some((name, rest)) = split_byte(declaration, b'(') {
        let (parameters, suffix) = split_byte(rest, b')').ok_or("unclosed parameter list")?;
        let (qualified_holder, name) = holder_and_name(name.trim_end())?;
        let holder = qualified_holder.map_or(class, |holder| symbols.intern(holder));
        let suffix = suffix.trim();
        let original = if suffix.is_empty() {
            None
        } else {
            let suffix = suffix
                .strip_prefix(':')
                .ok_or("invalid original line range")?;
            let (first, last) = split_byte(suffix, b':').unwrap_or((suffix, suffix));
            Some(range(first, last)?)
        };

        let method = symbols
            .intern_method(holder, name, ty, parameters.trim())
            .ok_or("invalid parameter type")?;
        Ok(Member::Method(
            residual,
            Entry {
                method,
                original,
                metadata: None,
            },
        ))
    } else {
        if residual.is_some() {
            return Err("field mapping has a line range");
        }
        let (holder, name) = holder_and_name(declaration)?;
        Ok(Member::Field(FieldMapping {
            renamed,
            class: holder.map_or(class, |holder| symbols.intern(holder)),
            name: symbols.intern(name),
            field_type: symbols.intern(ty),
            residual: None,
        }))
    }
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && !contains_whitespace(name)
}

// `char::is_whitespace` for ASCII, with a Unicode fallback.
fn is_ascii_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t'..=b'\r')
}

pub(crate) fn contains_whitespace(text: &str) -> bool {
    // Whitespace is either at most b' ' or part of a non-ASCII character.
    // Scan in fixed-size chunks so the check vectorizes, then confirm.
    let suspicious = |bytes: &[u8]| {
        bytes.iter().fold(false, |found, &byte| {
            found | (byte <= b' ') | (byte >= 0x80)
        })
    };
    let (chunks, remainder) = text.as_bytes().as_chunks::<16>();
    let found = chunks.iter().any(|chunk| suspicious(chunk)) || suspicious(remainder);
    found && text.contains(char::is_whitespace)
}

/// Same result as `str::trim`, with a fast path for ASCII boundaries.
pub(crate) fn trim(text: &str) -> &str {
    let bytes = text.as_bytes();
    let start = bytes
        .iter()
        .position(|&b| !is_ascii_space(b))
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|&b| !is_ascii_space(b))
        .map_or(start, |i| i + 1);
    let trimmed = &text[start..end];
    match (trimmed.as_bytes().first(), trimmed.as_bytes().last()) {
        (Some(&first), Some(&last)) if first >= 0x80 || last >= 0x80 => trimmed.trim(),
        _ => trimmed,
    }
}

fn holder_and_name(name: &str) -> Result<(Option<&str>, &str), &'static str> {
    let (holder, member) = if let Some((holder, member)) =
        memchr::memrchr(b'.', name.as_bytes()).map(|i| (&name[..i], &name[i + 1..]))
    {
        (Some(holder), member)
    } else {
        (None, name)
    };
    if holder.is_none_or(is_name) && is_name(member) {
        Ok((holder, member))
    } else {
        Err("invalid original member name")
    }
}

fn range(first: &str, last: &str) -> Result<LineRange, &'static str> {
    let parse = |value: &str| {
        value
            .trim()
            .parse::<i32>()
            .ok()
            .and_then(|value| u32::try_from(value).ok())
    };
    let (Some(mut first), Some(mut last)) = (parse(first), parse(last)) else {
        return Err("invalid line range");
    };
    // Older R8 versions sometimes emitted reversed ranges. A zero end
    // denotes a single position in those mappings.
    if first > last {
        if last == 0 {
            last = first;
        } else {
            std::mem::swap(&mut first, &mut last);
        }
    }
    Ok(LineRange {
        first_plus_one: NonZeroU32::new(first + 1).unwrap(),
        last,
    })
}

fn parse_callsite(value: &Value) -> Option<Callsite> {
    let mut positions = value["positions"]
        .as_object()?
        .iter()
        .map(|(key, value)| {
            let from = key.parse().ok()?;
            let to = value.as_u64().and_then(|n| u32::try_from(n).ok())?;
            Some((from, to))
        })
        .collect::<Option<Vec<(u32, u32)>>>()?;
    // Keys such as "1" and "01" parse to the same position. Keep the last one.
    positions.reverse();
    positions.sort_by_key(|&(from, _)| from);
    positions.dedup_by_key(|&mut (from, _)| from);
    Some(Callsite {
        positions: positions.into(),
        outline: value["outline"].as_str().map(str::to_owned),
    })
}

fn parse_rewrite(value: &Value, symbols: &mut SymbolBuilder) -> Option<Rewrite> {
    let arguments = |key: &str, prefix: &'static str| {
        let items = match value.get(key) {
            Some(items) => items.as_array()?.as_slice(),
            None => &[],
        };
        Some(
            items
                .iter()
                .map(move |item| item.as_str()?.strip_prefix(prefix)?.strip_suffix(')')),
        )
    };
    let exceptions = arguments("conditions", "throws(")?
        .map(|condition| condition.map(|name| symbols.intern(name)))
        .collect::<Option<_>>()?;
    let remove = arguments("actions", "removeInnerFrames(")?
        .try_fold(0usize, |total, action| {
            total.checked_add(action?.parse().ok()?)
        })?;
    Some(Rewrite { exceptions, remove })
}

fn parse_metadata(comment: &str) -> Option<Value> {
    if let Ok(value) = serde_json::from_str(comment) {
        return Some(value);
    }

    // Some R8 mappings use single-quoted strings and unquoted object keys.
    // Strict JSON, used in release maps, takes the fast path above.
    let mut json = String::with_capacity(comment.len());
    let mut chars = comment.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' | '\'' => {
                json.push('"');
                loop {
                    match chars.next()? {
                        end if end == ch => break,
                        '\\' => {
                            let escaped = chars.next()?;
                            if ch != '\'' || escaped != '\'' {
                                json.push('\\');
                            }
                            json.push(escaped);
                        }
                        '"' if ch == '\'' => json.push_str("\\\""),
                        literal => json.push(literal),
                    }
                }
                json.push('"');
            }
            '{' | ',' => {
                json.push(ch);
                // Only quote a token when a colon identifies it as an object key.
                while let Some(space) = chars.next_if(|ch| ch.is_whitespace()) {
                    json.push(space);
                }
                let start = json.len();
                while let Some(key) =
                    chars.next_if(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '$' | '.' | '-'))
                {
                    json.push(key);
                }
                let end = json.len();
                while let Some(space) = chars.next_if(|ch| ch.is_whitespace()) {
                    json.push(space);
                }
                if end > start && chars.peek() == Some(&':') {
                    json.insert(end, '"');
                    json.insert(start, '"');
                }
            }
            literal => json.push(literal),
        }
    }
    serde_json::from_str(&json).ok()
}

/// `str::split_once` for an ASCII byte, using a SIMD search.
pub(crate) fn split_byte(text: &str, byte: u8) -> Option<(&str, &str)> {
    let index = memchr::memchr(byte, text.as_bytes())?;
    Some((&text[..index], &text[index + 1..]))
}
