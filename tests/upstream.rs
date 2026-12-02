use std::sync::LazyLock;

use rs_retrace::{ClassFilter, Frame, RetraceContext, RetraceOptions, Retracer};
use serde_json::Value;

static FIXTURES: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("upstream/stack_traces.json")).unwrap());

fn join_lines(lines: &Value) -> String {
    lines
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

fn check_trace(name: &str) {
    let fixture = FIXTURES.get(name).unwrap();
    let versions = fixture["unknown_versions"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mapping = join_lines(&fixture["mapping"]);
    let retracer = Retracer::from_mapping(&mapping).unwrap();
    assert_eq!(retracer.warnings().len(), versions.len(), "{name}");
    for (warning, version) in retracer.warnings().iter().zip(versions) {
        assert!(
            warning.message.contains(version.as_str().unwrap()),
            "{name}: {warning:?}"
        );
    }
    let input = join_lines(&fixture["input"]);
    let expected = join_lines(&fixture["expected"]);
    let verbose = fixture.get("verbose").map(join_lines);
    let filter = ClassFilter::from_stack_trace(&input);
    let filtered = Retracer::from_mapping_with_filter(&mapping, &filter).unwrap();
    for retracer in [&retracer, &filtered] {
        assert_text(retracer, &input, &expected, RetraceOptions::default());
        assert_text(
            retracer,
            &input,
            verbose.as_deref().unwrap_or(&expected),
            RetraceOptions { verbose: true },
        );
    }
}

fn only<T>(items: &[T]) -> &T {
    let [item] = items else {
        panic!("expected one item, got {}", items.len());
    };
    item
}

fn assert_text(retracer: &Retracer, input: &str, expected: &str, options: RetraceOptions) {
    assert_eq!(
        retracer.retrace_stack_trace_with_options(input, options),
        expected
    );

    let mut context = RetraceContext::default();
    let streamed = input
        .split('\n')
        .flat_map(|line| retracer.retrace_line(line, &mut context, options))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(streamed, expected);
}

#[test]
fn ambiguous_inline_frames() {
    check_trace("AmbiguousInlineFramesStackTrace");
}

#[test]
fn ambiguous_method_verbose() {
    check_trace("AmbiguousMethodVerboseStackTrace");
}

#[test]
fn ambiguous_missing_line() {
    check_trace("AmbiguousMissingLineStackTrace");
}

#[test]
fn ambiguous_multiple_inline() {
    check_trace("AmbiguousMultipleInlineStackTrace");
}

#[test]
fn ambiguous_stack_trace() {
    check_trace("AmbiguousStackTrace");
}

#[test]
fn ambiguous_with_multiple_line_mappings() {
    check_trace("AmbiguousWithMultipleLineMappingsStackTrace");
}

#[test]
fn ambiguous_with_signature() {
    check_trace("AmbiguousWithSignatureStackTrace");
}

#[test]
fn auto_stack_trace() {
    check_trace("AutoStackTrace");
}

#[test]
fn circular_reference() {
    check_trace("CircularReferenceStackTrace");
}

#[test]
fn class_with_dash() {
    check_trace("ClassWithDashStackTrace");
}

#[test]
fn colon_in_file_name() {
    check_trace("ColonInFileNameStackTrace");
}

#[test]
fn different_line_number_span() {
    check_trace("DifferentLineNumberSpanStackTrace");
}

#[test]
fn exception_message_with_class_name_in_message() {
    check_trace("ExceptionMessageWithClassNameInMessage");
}

#[test]
fn file_name_extension() {
    check_trace("FileNameExtensionStackTrace");
}

#[test]
fn found_method_verbose() {
    check_trace("FoundMethodVerboseStackTrace");
}

#[test]
fn identity_mapping() {
    check_trace("IdentityMappingStackTrace");
}

#[test]
fn inline_file_name() {
    check_trace("InlineFileNameStackTrace");
}

#[test]
fn inline_file_name_with_inner_classes() {
    check_trace("InlineFileNameWithInnerClassesStackTrace");
}

#[test]
fn inline_in_outline() {
    check_trace("InlineInOutlineStackTrace");
}

#[test]
fn inline_no_line_assume_no_inline_ambiguous() {
    check_trace("InlineNoLineAssumeNoInlineAmbiguousStackTrace");
}

#[test]
fn inline_no_line_number_assume_no_inline() {
    check_trace("InlineNoLineNumberAssumeNoInlineStackTrace");
}

#[test]
fn inline_no_line_number() {
    check_trace("InlineNoLineNumberStackTrace");
}

#[test]
fn inline_no_line_with_base_entry_number_assume_no_inline() {
    check_trace("InlineNoLineWithBaseEntryNumberAssumeNoInlineStackTrace");
}

#[test]
fn inline_preamble_no_original() {
    check_trace("InlinePreambleNoOriginalStackTrace");
}

#[test]
fn inline_remove_frame_java17() {
    check_trace("InlineRemoveFrameJava17StackTrace");
}

#[test]
fn inline_source_file_context() {
    check_trace("InlineSourceFileContextStackTrace");
}

#[test]
fn inline_source_file() {
    check_trace("InlineSourceFileStackTrace");
}

#[test]
fn inline_with_line_numbers() {
    check_trace("InlineWithLineNumbersStackTrace");
}

#[test]
fn invalid_minified_range() {
    check_trace("InvalidMinifiedRangeStackTrace");
}

#[test]
fn invalid_original_range() {
    check_trace("InvalidOriginalRangeStackTrace");
}

#[test]
fn invalid_stack_trace() {
    check_trace("InvalidStackTrace");
}

#[test]
fn long_line() {
    check_trace("LongLineStackTrace");
}

#[test]
fn map_version_warning() {
    check_trace("MapVersionWarningStackTrace");
}

#[test]
fn member_field_overlap() {
    check_trace("MemberFieldOverlapStackTrace");
}

#[test]
fn moved_synthesized_info() {
    check_trace("MovedSynthetizedInfoStackTraceTest");
}

#[test]
fn multiple_dots_in_file_name() {
    check_trace("MultipleDotsInFileNameStackTrace");
}

#[test]
fn multiple_lines_no_line_number() {
    check_trace("MultipleLinesNoLineNumberStackTrace");
}

#[test]
fn multiple_map_versions_warning() {
    check_trace("MultipleMapVersionsWarningStackTrace");
}

#[test]
fn multiple_original_lines_no_line_number() {
    check_trace("MultipleOriginalLinesNoLineNumberStackTrace");
}

#[test]
fn named_module() {
    check_trace("NamedModuleStackTrace");
}

#[test]
fn no_obfuscated_line_number_with_override() {
    check_trace("NoObfuscatedLineNumberWithOverrideTest");
}

#[test]
fn no_obfuscation_range() {
    check_trace("NoObfuscationRangeMappingWithStackTrace");
}

#[test]
fn npe_inline_retrace() {
    check_trace("NpeInlineRetraceStackTrace");
}

#[test]
fn obfuscated_exception_class() {
    check_trace("ObfucatedExceptionClassStackTrace");
}

#[test]
fn obfuscated_range_to_single_line() {
    check_trace("ObfuscatedRangeToSingleLineStackTrace");
}

#[test]
fn outline_in_outline() {
    check_trace("OutlineInOutlineStackTrace");
}

#[test]
fn outline_simple() {
    check_trace("OutlineSimpleStackTrace");
}

#[test]
fn outline_with_inlining() {
    check_trace("OutlineWithInliningStackTrace");
}

#[test]
fn outside_line_range() {
    check_trace("OutsideLineRangeStackTraceTest");
}

#[test]
fn overload_same_line() {
    check_trace("OverloadSameLineTest");
}

#[test]
fn overloaded_with_and_without_range() {
    check_trace("OverloadedWithAndWithoutRangeStackTrace");
}

#[test]
fn proguard_stack_trace() {
    check_trace("PGStackTrace");
}

#[test]
fn preamble_line_number() {
    check_trace("PreambleLineNumberStackTrace");
}

#[test]
fn residual_signature_on_outer_frame() {
    check_trace("ResidualSignatureOnOuterFrameStackTrace");
}

#[test]
fn retrace_assertion_error() {
    check_trace("RetraceAssertionErrorStackTrace");
}

#[test]
fn single_line_no_line_number() {
    check_trace("SingleLineNoLineNumberStackTrace");
}

#[test]
fn source_file_name_synthesize() {
    check_trace("SourceFileNameSynthesizeStackTrace");
}

#[test]
fn source_file_with_number_and_empty() {
    check_trace("SourceFileWithNumberAndEmptyStackTrace");
}

#[test]
fn suppressed() {
    check_trace("SuppressedStackTrace");
}

#[test]
fn synthetic_lambda_method() {
    check_trace("SyntheticLambdaMethodStackTrace");
}

#[test]
fn synthetic_lambda_method_with_inlining() {
    check_trace("SyntheticLambdaMethodWithInliningStackTrace");
}

#[test]
fn trailing_whitespace() {
    check_trace("TrailingWhitespaceStackTrace");
}

#[test]
fn unicode_in_file_name() {
    check_trace("UnicodeInFileNameStackTrace");
}

#[test]
fn unknown_source() {
    check_trace("UnknownSourceStackTrace");
}

#[test]
fn verbose_unknown() {
    check_trace("VerboseUnknownStackTrace");
}

// Adapted from RetraceIdentifiersWithNumbersTest.java.
// Copyright (c) 2024, the R8 project authors.
#[test]
fn structured_frames_use_identifiers_with_leading_digits() {
    let mapping = r#"# {'id':'com.android.tools.r8.mapping','version':'2.2'}
123pkg.456Foo -> 321pkg.654Foo:
# {'id':'sourceFile','fileName':'456Foo.java'}
    123pkg.1A 2foo(123pkg.1B):100 -> 1a
    0:10:123pkg.1A 2bar(123pkg.1B):42:42 -> 1b
"#;
    let retracer = Retracer::from_mapping(mapping).unwrap();
    let input = Frame {
        class: "321pkg.654Foo",
        method: "1a",
        file: Some("100SourceFile"),
        line: Some(400),
    };
    let mut context = RetraceContext::default();
    let mut check = |input, method, line| {
        let result = retracer.retrace_frame(input, &mut context);
        let frame = only(only(&result.alternatives));
        assert_eq!(frame.class, "123pkg.456Foo");
        assert_eq!(frame.method, method);
        assert_eq!(frame.file.as_deref(), Some("456Foo.java"));
        assert_eq!(frame.line, Some(line));
    };
    check(input, "2foo", 100);
    check(
        Frame {
            method: "1b",
            line: Some(7),
            ..input
        },
        "2bar",
        42,
    );
}

// Adapted from InvalidMappingRangesB309080420Test.java.
// Copyright (c) 2023, the R8 project authors.
#[test]
fn accepts_legacy_ranges_with_a_zero_end() {
    let mapping = r#"a.q -> a.q:
    1:1:void a(com.example.Foo) -> a
    2:0:void a() -> a
    12:21:void a(android.content.Intent) -> a
a.x -> a.x:
    1:1:void a(com.example.Foo) -> a
    11:2:void a() -> a
    12:21:void a(android.content.Intent) -> a
    22:41:void <clinit>$more$stuff() -> clinit$move$stuff
.Foo -> o.bar:
"#;
    let retracer = Retracer::from_mapping(mapping).unwrap();
    assert!(retracer.warnings().is_empty());
    assert_eq!(
        retracer.retrace_stack_trace_with_options(
            " at a.q.a(Unknown Source:2)\n at a.x.a(Unknown Source:11)",
            RetraceOptions { verbose: true },
        ),
        " at a.q.void a()(q.java:2)\n at a.x.void a()(x.java:11)",
    );
    assert_eq!(retracer.retrace_class("o.bar"), ".Foo");
    assert_eq!(
        retracer.retrace_method("a.x", "clinit$move$stuff")[0].name,
        "<clinit>$more$stuff",
    );
}

// Adapted from api/RetraceApiAmbiguousOriginalRangeTest.java.
// Copyright (c) 2021, the R8 project authors.
#[test]
fn structured_frames_preserve_all_ambiguous_source_positions() {
    let mapping = r#"com.android.tools.r8.naming.retrace.Main -> a:
  1:1:void method():42:44 -> a
  2:4:void method():45:46 -> a
  5:6:void method():47:47 -> a
"#;
    let retracer = Retracer::from_mapping(mapping).unwrap();
    let original_positions = |line| {
        retracer
            .retrace_frame_with_descriptor(
                Frame {
                    class: "a",
                    method: "a",
                    file: None,
                    line: Some(line),
                },
                "()V",
                &mut RetraceContext::default(),
            )
            .alternatives
            .iter()
            .map(|frames| only(frames).line.unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(original_positions(1), [42, 43, 44]);
    assert_eq!(original_positions(3), [45, 46]);
    assert_eq!(original_positions(5), [47]);
}

// Adapted from api/RetraceApiResidualSignatureTest.java.
// Copyright (c) 2022, the R8 project authors.
#[test]
fn typed_lookups_handle_changed_method_and_field_types() {
    let mapping = r#"# { id: 'com.android.tools.r8.mapping', version: 'experimental' }
some.Class -> a:
  some.SuperType field -> a
  # { id:'com.android.tools.r8.residualsignature',signature:'Ljava/lang/Object;' }
  some.SubType field -> a
  # { id:'com.android.tools.r8.residualsignature',signature:'Lsome/SuperType;' }
  void foo(int, int) -> x
  # { id: 'com.android.tools.r8.residualsignature', signature: '(I)V' }
  void foo(int) -> x
  # { id: 'com.android.tools.r8.residualsignature', signature: '()V' }
"#;
    let retracer = Retracer::from_mapping(mapping).unwrap();
    let check_method = |descriptor, expected: &[&str]| {
        let methods = retracer.retrace_method_with_descriptor("a", "x", descriptor);
        let method = only(&methods);
        assert_eq!(method.class, "some.Class");
        assert_eq!(method.name, "foo");
        assert_eq!(method.return_type, "void");
        assert_eq!(method.parameters, expected);
    };
    let check_field = |descriptor, expected| {
        let fields = retracer.retrace_field_with_descriptor("a", "a", descriptor);
        let field = only(&fields);
        assert_eq!(field.class, "some.Class");
        assert_eq!(field.name, "field");
        assert_eq!(field.field_type, expected);
    };

    check_method("(I)V", &["int", "int"]);
    check_method("()V", &["int"]);
    check_field("Ljava/lang/Object;", "some.SuperType");
    check_field("Lsome/SuperType;", "some.SubType");
}

// Adapted from MemberFieldOverlapStackTrace.java's inspectField assertion.
// Copyright (c) 2020, the R8 project authors.
#[test]
fn field_lookup_ignores_methods_with_the_same_residual_name() {
    let mapping = join_lines(&FIXTURES["MemberFieldOverlapStackTrace"]["mapping"]);
    let retracer = Retracer::from_mapping(&mapping).unwrap();
    let fields = retracer.retrace_field("a.A", "a");
    assert_eq!(only(&fields).name, "field");
}
