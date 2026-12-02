// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::fmt::Write;

use rs_retrace::{ClassFilter, Frame, MappingError, RetraceContext, RetraceOptions, Retracer};

fn load(mapping: &str) -> Retracer {
    let retracer = Retracer::from_reader(mapping.as_bytes()).unwrap();
    assert!(retracer.warnings().is_empty(), "{:?}", retracer.warnings());
    retracer
}

fn assert_syntax_error(result: Result<Retracer, MappingError>, line: usize) {
    let error = result.unwrap_err();
    assert!(
        matches!(error, MappingError::Syntax { line: actual, .. } if actual == line),
        "expected syntax error on line {line}, got {error}"
    );
}

#[test]
fn restores_classes_exceptions_and_continuous_line_ranges() {
    let retracer = load(concat!(
        "\u{feff}com.example.Main -> a:\r\n",
        "    1:4:void run():42:45 -> b\r\n",
        "com.example.Failure -> c:\r\n",
    ));
    let input = "Caused by: c: an error occurred\r\n    at a.b(SourceFile:3)\r\n    ... 1 more";
    assert_eq!(
        retracer.retrace_stack_trace(input),
        "Caused by: com.example.Failure: an error occurred\r\n    at com.example.Main.run(Main.java:44)\r\n    ... 1 more"
    );
}

#[test]
fn expands_inline_frames_and_uses_their_own_source_files() {
    let retracer = load(
        r#"com.example.Main -> a:
    5:5:void com.example.Operations.calculate():110:110 -> b
    5:5:void run():42 -> b
com.example.Operations -> c:
    # {'id': 'sourceFile', fileName: 'Opérations.kt'}
"#,
    );
    assert_eq!(
        retracer.retrace_stack_trace("    at loader/mod@9/a.b(SourceFile:5) ~[app.jar]\r\n"),
        concat!(
            "    at loader/mod@9/com.example.Operations.calculate(Opérations.kt:110) ~[app.jar]\r\n",
            "    at loader/mod@9/com.example.Main.run(Main.java:42) ~[app.jar]\r\n",
        )
    );
    let methods = retracer.retrace_method("a", "b");
    assert_eq!(methods.len(), 1);
    assert_eq!(methods[0].name, "run");
}

#[test]
fn keeps_ambiguous_overloads_and_renders_their_signatures() {
    let retracer =
        load("com.example.Job -> a:\n    void run(java.lang.String) -> b\n    int run(int) -> b\n");
    let trace = "    at a.b(SourceFile)";
    assert_eq!(
        retracer.retrace_stack_trace(trace),
        "    at com.example.Job.run(Job.java)"
    );
    assert_eq!(
        retracer.retrace_stack_trace_with_options(trace, RetraceOptions { verbose: true }),
        "    at com.example.Job.int run(int)(Job.java)\n    <OR> at com.example.Job.void run(java.lang.String)(Job.java)",
    );
    let result = retracer.retrace_frame(
        Frame {
            class: "a",
            method: "b",
            file: None,
            line: None,
        },
        &mut RetraceContext::default(),
    );
    assert_eq!(result.alternatives.len(), 2);
    assert_eq!(
        result.alternatives[0][0]
            .signature
            .as_ref()
            .unwrap()
            .parameters,
        ["java.lang.String"]
    );
}

#[test]
fn expands_original_positions_when_a_residual_line_represents_a_range() {
    let retracer = load("example.Job -> a:\n    8:8:void run():22:24 -> b\n");
    assert_eq!(
        retracer.retrace_stack_trace("\tat a.b(SourceFile:8)"),
        "\tat example.Job.run(Job.java:22)\n\t<OR> at example.Job.run(Job.java:23)\n\t<OR> at example.Job.run(Job.java:24)"
    );
}

#[test]
fn uses_catch_all_mappings_without_a_residual_position() {
    let retracer = load(
        "example.Job -> a:\n    0:65535:void run():42:42 -> b\n    1:9:void submit():80:88 -> c\n",
    );
    assert_eq!(
        retracer.retrace_stack_trace("    at a.b(SourceFile:0)\n    at a.c(Unknown Source)"),
        "    at example.Job.run(Job.java:42)\n    at example.Job.submit(Job.java)"
    );
}

#[test]
fn preserves_unmapped_lines_and_retraces_only_the_class_outside_a_method_range() {
    let retracer = load("example.Job -> a:\n    1:3:void run():42:44 -> b\n");
    assert_eq!(
        retracer.retrace_stack_trace(
            "arbitrary log text\n    at library.Foo.bar(Native Method)\n    at a.b(SourceFile:12)\n"
        ),
        "arbitrary log text\n    at library.Foo.bar(Native Method)\n    at example.Job.b(Job.java:12)\n"
    );
}

#[test]
fn removes_only_the_synthesized_outer_frame() {
    let retracer = load(
        r#"# {id: 'com.android.tools.r8.mapping', version: '1.0'}
example.Lambda -> a:
    1:1:void example.Job.callback():7:7 -> b
    1:1:void run():8 -> b
    # {id: 'com.android.tools.r8.synthesized'}
    2:2:void run():9:9 -> b
"#,
    );
    assert_eq!(
        retracer.retrace_stack_trace("    at a.b(SourceFile:1)\n    at a.b(SourceFile:2)\n"),
        "    at example.Job.callback(Job.java:7)\n"
    );
}

#[test]
fn rewrites_outline_positions_using_the_next_frame() {
    let retracer = load(
        r#"# {"id":"com.android.tools.r8.mapping","version":"2.2"}
example.Outline -> a:
    1:2:int outline() -> a
    # {id: 'com.android.tools.r8.outline'}
example.Worker -> b:
    4:4:int run(int):98:98 -> s
    5:5:int run(int):100:100 -> s
    27:27:int run(int):0:0 -> s
    # {id: 'com.android.tools.r8.outlineCallsite', positions: {'1': 4, '2': 5}, outline: 'La;a()I'}
"#,
    );
    assert_eq!(
        retracer.retrace_stack_trace(
            "    at a.a(:1)\n    at b.s(:27)\n    at a.a(:2)\n    at b.s(:27)\n    at b.s(:27)"
        ),
        "    at example.Worker.run(Worker.java:98)\n    at example.Worker.run(Worker.java:100)\n    at example.Worker.run(Worker.java)",
    );
    // An unmapped frame between the outline and its call site keeps the position.
    assert_eq!(
        retracer.retrace_stack_trace(
            "    at a.a(:2)\n    at java.lang.Thread.run(Thread.java:1)\n    at b.s(:27)"
        ),
        "    at java.lang.Thread.run(Thread.java:1)\n    at example.Worker.run(Worker.java:100)",
    );
}

#[test]
fn applies_exception_rewrites_only_to_the_following_frame() {
    let retracer = load(
        r#"# {"id":"com.android.tools.r8.mapping","version":"2.0"}
example.Job -> a:
    4:4:void example.Other.inlinee():23:23 -> b
    4:4:void run():7 -> b
    # {id: 'com.android.tools.r8.rewriteFrame', conditions: ['throws(Ljava/lang/NullPointerException;)'], actions: ['removeInnerFrames(1)']}
"#,
    );
    assert_eq!(
        retracer.retrace_stack_trace(
            "java.lang.NullPointerException: error\n    at a.b(:4)\n    at a.b(:4)"
        ),
        concat!(
            "java.lang.NullPointerException: error\n",
            "    at example.Job.run(Job.java:7)\n",
            "    at example.Other.inlinee(Other.java:23)\n",
            "    at example.Job.run(Job.java:7)",
        )
    );

    // Frames and lines that map to no method range keep the pending exception.
    assert_eq!(
        retracer.retrace_stack_trace(concat!(
            "java.lang.NullPointerException: error\n",
            "    at java.lang.Thread.run(Thread.java:1)\n",
            "    at a.b(:9)\n",
            "    at a.missing(:1)\n",
            "some text\n",
            "\n",
            "    at a.b(:4)\n",
            "    at a.b(:4)",
        )),
        concat!(
            "java.lang.NullPointerException: error\n",
            "    at java.lang.Thread.run(Thread.java:1)\n",
            "    at example.Job.b(Job.java:9)\n",
            "    at example.Job.missing(Job.java:1)\n",
            "some text\n",
            "\n",
            "    at example.Job.run(Job.java:7)\n",
            "    at example.Other.inlinee(Other.java:23)\n",
            "    at example.Job.run(Job.java:7)",
        )
    );
}

#[test]
fn matches_rewrite_conditions_against_the_residual_exception_name() {
    let retracer = load(
        r#"# {"id":"com.android.tools.r8.mapping","version":"2.0"}
example.Failure -> e:
example.Job -> a:
    4:4:void example.Other.inlinee():23:23 -> b
    4:4:void run():7 -> b
    # {id: 'com.android.tools.r8.rewriteFrame', conditions: ['throws(Le;)'], actions: ['removeInnerFrames(1)']}
    5:5:void example.Other.inlinee():24:24 -> b
    5:5:void run():8 -> b
    # {id: 'com.android.tools.r8.rewriteFrame', conditions: ['throws(Lexample/Failure;)'], actions: ['removeInnerFrames(1)']}
"#,
    );
    assert_eq!(
        retracer.retrace_stack_trace(concat!(
            "e: error\n    at a.b(:4)\n    at a.b(:5)\n",
            "e: error\n    at a.b(:5)\n",
            "example.Failure: error\n    at a.b(:5)",
        )),
        concat!(
            "example.Failure: error\n",
            "    at example.Job.run(Job.java:7)\n",
            "    at example.Other.inlinee(Other.java:24)\n",
            "    at example.Job.run(Job.java:8)\n",
            "example.Failure: error\n",
            "    at example.Other.inlinee(Other.java:24)\n",
            "    at example.Job.run(Job.java:8)\n",
            "example.Failure: error\n",
            "    at example.Job.run(Job.java:8)",
        )
    );
}

#[test]
fn resolves_overloads_through_residual_method_and_field_descriptors() {
    let retracer = load(
        r#"# {"id":"com.android.tools.r8.mapping","version":"2.2"}
example.Payload -> p:
example.Job -> a:
    long count -> x
    # {"id":"com.android.tools.r8.residualsignature","signature":"I"}
    example.Payload[] items -> x
    void run(java.lang.String) -> b
    # {"id":"com.android.tools.r8.residualsignature","signature":"(I)V"}
    example.Payload run(example.Payload[]) -> b
"#,
    );
    assert_eq!(retracer.retrace_type("p[][]"), "example.Payload[][]");
    assert_eq!(
        retracer.retrace_field_with_descriptor("a", "x", "I")[0].name,
        "count"
    );
    assert_eq!(
        retracer.retrace_field_with_descriptor("a", "x", "[Lp;")[0].name,
        "items"
    );
    assert_eq!(
        retracer.retrace_method_with_descriptor("a", "b", "(I)V")[0].parameters,
        ["java.lang.String"]
    );
    assert_eq!(
        retracer.retrace_method_with_descriptor("a", "b", "([Lp;)Lp;")[0].return_type,
        "example.Payload"
    );
    assert!(retracer
        .retrace_method_with_descriptor("a", "b", "(J)V")
        .is_empty());
    let result = retracer.retrace_frame_with_descriptor(
        Frame {
            class: "a",
            method: "b",
            file: None,
            line: Some(23),
        },
        "(I)V",
        &mut RetraceContext::default(),
    );
    assert_eq!(result.alternatives.len(), 1);
    assert_eq!(result.alternatives[0][0].line, Some(23));
}

#[test]
fn ignores_versioned_metadata_in_unversioned_mappings() {
    let retracer = load(
        r#"
example.Job -> a:
    # {"id":"sourceFile","fileName":"Actual.java"}
    void run() -> b
    # {"id":"com.android.tools.r8.synthesized"}
"#,
    );
    assert_eq!(
        retracer.retrace_stack_trace("    at a.b(SourceFile)"),
        "    at example.Job.run(Actual.java)",
    );
}

#[test]
fn diagnoses_invalid_mapping_rows_and_future_mapping_versions() {
    assert_syntax_error(
        Retracer::from_mapping("example.Job -> a:\n    broken mapping\n"),
        2,
    );
    let future = Retracer::from_mapping(
        "# {id: 'com.android.tools.r8.mapping', version: '9.0'}\nexample.Job -> a:\n",
    )
    .unwrap();
    assert_eq!(future.warnings().len(), 1);
    assert_eq!(future.warnings()[0].line, 1);
    assert_eq!(future.retrace_class("a"), "example.Job");
}

#[test]
fn reads_strings_and_readers_line_by_line_alike() {
    let mapping = concat!(
        "example.Job -> a:\r\n",
        "\n",
        "    1:1:void run():7:7 -> b\r\n",
        "    # {id: 'com.android.tools.r8.synthesized', broken\n",
        "example.Last -> c:",
    );
    // A tiny buffer splits lines across reads.
    let from_reader =
        |input: &[u8]| Retracer::from_reader(std::io::BufReader::with_capacity(3, input));
    for retracer in [
        Retracer::from_mapping(mapping).unwrap(),
        from_reader(mapping.as_bytes()).unwrap(),
    ] {
        assert_eq!(retracer.warnings().len(), 1);
        assert_eq!(retracer.warnings()[0].line, 4);
        assert_eq!(
            retracer.retrace_stack_trace("    at a.b(:1)"),
            "    at example.Job.run(Job.java:7)"
        );
        assert_eq!(retracer.retrace_class("c"), "example.Last");
    }

    let broken = "example.Job -> a:\n\n    broken mapping";
    for error in [
        Retracer::from_mapping(broken).unwrap_err(),
        from_reader(broken.as_bytes()).unwrap_err(),
    ] {
        assert!(
            matches!(error, MappingError::Syntax { line: 3, .. }),
            "{error:?}"
        );
    }
    let error = from_reader(b"example.Job -> a:\n\xff -> b:\n").unwrap_err();
    assert!(
        matches!(&error, MappingError::Io(error) if error.kind() == std::io::ErrorKind::InvalidData),
        "{error:?}"
    );
}

#[test]
fn finds_positions_and_gaps_in_many_ordered_ranges() {
    let mut mapping = String::from("example.Job -> a:\n");
    for line in 1..=64 {
        let residual = line * 3;
        let original = line + 100;
        writeln!(
            mapping,
            "    {residual}:{residual}:void run():{original} -> b"
        )
        .unwrap();
    }
    let retracer = load(&mapping);
    assert_eq!(
        retracer.retrace_stack_trace("    at a.b(SourceFile:192)\n    at a.b(SourceFile:191)"),
        "    at example.Job.run(Job.java:164)\n    at example.Job.b(Job.java:191)"
    );
}

#[test]
fn uses_mapping_order_for_overlapping_ranges() {
    let retracer = load(
        "example.Job -> a:\n    12:15:void run():42:45 -> b\n    11:14:void run():90:93 -> b\n",
    );
    assert_eq!(
        retracer.retrace_stack_trace("    at a.b(SourceFile:12)"),
        "    at example.Job.run(Job.java:42)"
    );
}

#[test]
fn carries_synthetic_metadata_across_ranges_for_the_same_residual_signature() {
    let retracer = load(
        r#"# {"id":"com.android.tools.r8.mapping","version":"2.2"}
example.Job -> a:
    1:1:void run():42:42 -> b
    1:1:void a.run():0 -> b
    # {"id":"com.android.tools.r8.synthesized"}
    2:2:void example.Work.execute():59:59 -> b
    2:2:void run():43 -> b
"#,
    );
    assert_eq!(
        retracer.retrace_stack_trace("    at a.b(:1)\n    at a.b(:2)\n    at a.b()\n"),
        "    at example.Job.run(Job.java:42)\n    at example.Work.execute(Work.java:59)\n"
    );
}

#[test]
fn scans_prefixed_frames_and_preserves_module_and_jar_suffixes() {
    let retracer = load("example.Job -> a:\n    7:7:void <init>():21:21 -> <init>\n");
    let input = concat!(
        "E Runtime: format at unknown, actual frame at loader/mod@9/a.<init> (源:内.kt:007) ~[app.jar:1.0]\n",
        "    at a.<init>(SourceFile:7) [unrecognized suffix]\n",
    );
    let expected = concat!(
        "E Runtime: format at unknown, actual frame at loader/mod@9/example.Job.<init> (Job.kt:21) ~[app.jar:1.0]\n",
        "    at a.<init>(SourceFile:7) [unrecognized suffix]\n",
    );
    assert_eq!(retracer.retrace_stack_trace(input), expected);
}

#[test]
fn scans_bare_and_prefixed_exception_headers() {
    let retracer = load("example.Failure -> a:\n");
    let input = concat!(
        "a: failed\n",
        "Exception in thread \"main\" a: something failed\n",
        "Caused by: a: an error occurred\n",
        "    Suppressed: a\n",
    );
    let expected = concat!(
        "example.Failure: failed\n",
        "Exception in thread \"main\" example.Failure: something failed\n",
        "Caused by: example.Failure: an error occurred\n",
        "    Suppressed: example.Failure\n",
    );
    assert_eq!(retracer.retrace_stack_trace(input), expected);
}

#[test]
fn normalizes_lenient_metadata_without_touching_quoted_content() {
    let retracer = load(
        r#"example.Job -> a:
    # {id: 'sourceFile', fileName: 'O\'Reilly "v2"\\Job.kt'}
    void run() -> b
"#,
    );
    assert_eq!(
        retracer.source_file("example.Job"),
        Some("O'Reilly \"v2\"\\Job.kt")
    );
}

#[test]
fn filtered_mapping_keeps_the_trace_classes_and_every_source_file() {
    let mapping = r#"com.example.Main -> a:
    # {"id":"sourceFile","fileName":"Main.kt"}
    5:5:void com.example.Operations.calculate():110:110 -> b
    5:5:void run():42 -> b
com.example.Operations -> c:
    # {"id":"sourceFile","fileName":"Operations.kt"}
    1:1:void calculate():110:110 -> a
com.example.Failure -> d:
"#;
    let trace =
        "d: failed\n    at a.b(SourceFile:5)\r\n    at java.lang.Thread.run(Thread.java:1)\n";
    let filter = ClassFilter::from_stack_trace(trace);
    let expected = concat!(
        "com.example.Failure: failed\n",
        "    at com.example.Operations.calculate(Operations.kt:110)\r\n",
        "    at com.example.Main.run(Main.kt:42)\r\n",
        "    at java.lang.Thread.run(Thread.java:1)\n",
    );
    for filtered in [
        Retracer::from_mapping_with_filter(mapping, &filter).unwrap(),
        Retracer::from_reader_with_filter(mapping.as_bytes(), &filter).unwrap(),
    ] {
        assert_eq!(filtered.retrace_stack_trace(trace), expected);
        assert_eq!(filtered.retrace_class("c"), "com.example.Operations");
        assert!(filtered.retrace_method("c", "a").is_empty());
    }
}

#[test]
fn filtered_mapping_still_requires_a_class_before_members() {
    let mapping = concat!(
        "skipped.Class -> a:\n",
        "# {\"id\":\"com.android.tools.r8.mapping\",\"version\":\"2.2\"}\n",
        "    void run() -> b\n",
    );
    assert_syntax_error(
        Retracer::from_mapping_with_filter(mapping, &ClassFilter::new()),
        3,
    );
}

#[test]
fn filtered_mapping_skips_malformed_members() {
    // The stray colon must not make the skipped method look like a class.
    let mapping = concat!(
        "unused.Class -> u:\n",
        "    void noArrow() b\n",
        "    void trailingColon() -> a:\n",
        " com.example.Main -> a:\n",
        "    1:1:void run():7:7 -> b\n",
    );
    let trace = "    at a.b(SourceFile:1)";
    let mut filter = ClassFilter::from_stack_trace(trace);
    let filtered = Retracer::from_mapping_with_filter(mapping, &filter).unwrap();
    assert_eq!(
        filtered.retrace_stack_trace(trace),
        "    at com.example.Main.run(Main.java:7)"
    );

    filter.insert("u");
    assert_syntax_error(Retracer::from_mapping_with_filter(mapping, &filter), 2);
}

#[test]
fn filtered_mapping_reads_an_escaped_version_header() {
    // The header enables synthesized metadata, which removes the outer frame.
    let mapping = r#"unused.Class -> u:
    void run() -> a
# {"id":"com.android.tools.r8.m\u0061pping","version":"2.2"}
com.example.Main -> a:
    1:1:void com.example.Main.run():7:7 -> b
    1:1:void com.example.Main.access$run():0:0 -> b
    # {"id":"com.android.tools.r8.synthesized"}
"#;
    let trace = "    at a.b(SourceFile:1)";
    let full = Retracer::from_mapping(mapping).unwrap();
    let filtered =
        Retracer::from_mapping_with_filter(mapping, &ClassFilter::from_stack_trace(trace)).unwrap();
    let expected = "    at com.example.Main.run(Main.java:7)";
    assert_eq!(full.retrace_stack_trace(trace), expected);
    assert_eq!(filtered.retrace_stack_trace(trace), expected);
}

#[test]
fn stack_trace_filter_splits_lines_like_retrace_stack_trace() {
    // A final bare `\r` stays part of the line, which is then not a frame.
    let trace = "    at a.b(SourceFile:1)\r\n    at c.d(SourceFile:1)\r";
    let filter = ClassFilter::from_stack_trace(trace);
    assert!(filter.contains("a"));
    assert!(!filter.contains("c"));
    let retracer = load("x.C -> c:\n    1:1:void d():5:5 -> d\n");
    assert_eq!(retracer.retrace_stack_trace(trace), trace);
}

#[test]
fn filtered_mapping_ignores_malformed_metadata_of_skipped_members() {
    let mapping = r#"# {"id":"com.android.tools.r8.mapping","version":"2.2"}
unused.Class -> u:
    int count -> a
    # {"id":"com.android.tools.r8.residualsignature","signature":"\u0051
    # {"id":"com.android.tools.r8.residualsignature","signature":"Q
    void run() -> b
    # {"id":"com.android.tools.r8.residualsignature","signature":"\u0051"}
"#;
    assert_eq!(Retracer::from_mapping(mapping).unwrap().warnings().len(), 3);
    let filtered = Retracer::from_mapping_with_filter(mapping, &ClassFilter::new()).unwrap();
    assert!(filtered.warnings().is_empty(), "{:?}", filtered.warnings());
}

#[test]
fn filtered_mapping_still_rejects_malformed_class_headers() {
    let filter = ["b"].into_iter().collect();
    for header in [
        "com.example. Other -> b:",
        "com.example.Other b:",
        "    com.example.Other -> b c:",
    ] {
        let mapping = format!("unused.Class -> u:\n{header}\n");
        assert_syntax_error(Retracer::from_mapping_with_filter(&mapping, &filter), 2);
    }
}
