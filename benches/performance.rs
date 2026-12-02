// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::fmt::Write;
use std::hint::black_box;
use std::time::{Duration, Instant};

use rs_retrace::{ClassFilter, Frame, RetraceContext, Retracer};

const CLASSES: usize = 4_096;
const RANGES_PER_CLASS: usize = 40;
const LARGE_METHOD_RANGES: u32 = 8_192;
const FRAMES_PER_TRACE: usize = 12;
const TEXT_TRACES: usize = 8_192;
const STRUCTURED_FRAMES: usize = 65_536;
const SAMPLE_COUNT: usize = 7;

fn main() {
    // Cargo may run a harness-free benchmark as part of test --all-targets.
    if !std::env::args().any(|arg| arg == "--bench") {
        return;
    }

    let mapping = mapping();
    let retracer = Retracer::from_mapping(&mapping).unwrap();
    assert!(retracer.warnings().is_empty());

    benchmark_mapping(&mapping);
    benchmark_text(&retracer);
    benchmark_structured_frames(&retracer);
}

fn benchmark_mapping(mapping: &str) {
    println!("Generated mapping: {:.1} MiB", mib(mapping.len()));
    measure("Load and index mapping", mib(mapping.len()), "MiB", || {
        black_box(Retracer::from_mapping(black_box(mapping)).unwrap());
    });

    // Load only the classes of one trace, as `--trace-classes-only` does.
    let trace = text_trace(0);
    let filter = ClassFilter::from_stack_trace(&trace);
    let filtered = Retracer::from_mapping_with_filter(mapping, &filter).unwrap();
    let full = Retracer::from_mapping(mapping).unwrap();
    assert_eq!(
        filtered.retrace_stack_trace(&trace),
        full.retrace_stack_trace(&trace)
    );
    measure(
        "Load mapping for one trace",
        mib(mapping.len()),
        "MiB",
        || {
            black_box(Retracer::from_mapping_with_filter(black_box(mapping), &filter).unwrap());
        },
    );
}

fn benchmark_text(retracer: &Retracer) {
    // One trace per call, with regular frames, inlining, a missing position
    // with ambiguous overloads, and an unmapped frame.
    let traces: Vec<_> = (0..TEXT_TRACES).map(text_trace).collect();
    let check = retracer.retrace_stack_trace(&traces[0]);
    assert!(check.starts_with("com.example.Failure: request failed\n"));
    assert!(check.contains("com.example.Helper.calculate(Helper.java:4)"));
    assert!(check.contains("<OR> at com.example.Worker0.onSuccess(Worker0.java)"));
    assert!(check.contains("at java.lang.Thread.run(Thread.java:10)"));

    measure(
        "Retrace text stack traces",
        (TEXT_TRACES * FRAMES_PER_TRACE) as f64,
        "frames",
        || {
            for trace in &traces {
                black_box(retracer.retrace_stack_trace(black_box(trace)));
            }
        },
    );
}

fn benchmark_structured_frames(retracer: &Retracer) {
    // Vary positions in a long, ordered range table.
    let frames: Vec<_> = (0..STRUCTURED_FRAMES)
        .map(|index| Frame {
            class: "p.L",
            method: "a",
            file: Some("SourceFile"),
            line: Some((index as u32 * 127) % LARGE_METHOD_RANGES + 1),
        })
        .collect();
    let mut context = RetraceContext::default();
    let check = retracer.retrace_frame(frames[1], &mut context);
    assert_eq!(check.alternatives[0][0].method, "largeMethod");
    assert_eq!(check.alternatives[0][0].line, Some(1_128));

    measure(
        "Retrace structured frames",
        frames.len() as f64,
        "frames",
        || {
            let mut context = RetraceContext::default();
            for frame in &frames {
                black_box(retracer.retrace_frame(black_box(*frame), &mut context));
            }
        },
    );
}

fn measure(label: &str, units: f64, unit_name: &str, mut run: impl FnMut()) {
    run();
    let mut samples = [Duration::ZERO; SAMPLE_COUNT];
    for sample in &mut samples {
        let start = Instant::now();
        run();
        *sample = start.elapsed();
    }
    samples.sort_unstable();
    let median = samples[SAMPLE_COUNT / 2].as_secs_f64();
    println!(
        "{label:<27} {:>8.2} ms   {:>12.1} {unit_name}/s",
        median * 1_000.0,
        units / median,
    );
}

fn mapping() -> String {
    let mut mapping = String::from(concat!(
        "# {\"id\":\"com.android.tools.r8.mapping\",\"version\":\"2.2\"}\n",
        "com.example.Failure -> e:\n",
    ));
    for class in 0..CLASSES {
        writeln!(mapping, "com.example.Worker{class} -> p.C{class}:").unwrap();
        writeln!(
            mapping,
            r#"# {{"id":"sourceFile","fileName":"Worker{class}.java"}}"#
        )
        .unwrap();
        mapping.push_str(concat!(
            "    int count -> f\n",
            "    void onSuccess(java.lang.String) -> b\n",
            "    void onError(int) -> b\n",
            "    0:65535:void finish():70:70 -> c\n",
        ));
        for position in 1..=RANGES_PER_CLASS {
            if position % 4 == 0 {
                writeln!(
                    mapping,
                    "    {position}:{position}:int com.example.Helper.calculate(int):{position}:{position} -> a",
                )
                .unwrap();
            }
            let original = position + 100;
            writeln!(
                mapping,
                "    {position}:{position}:void process(int):{original}:{original} -> a",
            )
            .unwrap();
        }
    }

    mapping.push_str("com.example.Large -> p.L:\n");
    for position in 1..=LARGE_METHOD_RANGES {
        let original = position + 1_000;
        writeln!(
            mapping,
            "    {position}:{position}:void largeMethod():{original}:{original} -> a",
        )
        .unwrap();
    }
    mapping
}

fn text_trace(index: usize) -> String {
    let class = index % CLASSES;
    let mut trace = String::from("e: request failed\n");
    for frame in 0..FRAMES_PER_TRACE - 4 {
        let position = (index + frame * 7) % RANGES_PER_CLASS + 1;
        writeln!(trace, "    at p.C{class}.a(SourceFile:{position})").unwrap();
    }
    writeln!(trace, "    at p.C{class}.a(SourceFile:4)").unwrap();
    writeln!(trace, "    at p.C{class}.b(Unknown Source)").unwrap();
    writeln!(trace, "    at p.C{class}.c()").unwrap();
    trace.push_str("    at java.lang.Thread.run(Thread.java:10)\n");
    trace
}

fn mib(bytes: usize) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}
