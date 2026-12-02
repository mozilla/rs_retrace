// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const MAPPING: &str = "\
# {\"id\":\"com.android.tools.r8.mapping\",\"version\":\"2.2\"}
com.example.Failure -> e:
com.example.Main -> a:
    1:1:void run():42:42 -> b
    void run(int) -> c
    void run(java.lang.String) -> c
";

/// A file in a directory unique to this test process.
fn file(name: &str, contents: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("retrace-cli-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join(name);
    std::fs::write(&path, contents).unwrap();
    path
}

fn retrace(arguments: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_retrace"))
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input
        .write_all(stdin.unwrap_or_default().as_bytes())
        .unwrap();
    drop(input);
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn retraces_a_stack_trace_file() {
    let mapping = file("file.mapping.txt", MAPPING);
    // R8 reads lines regardless of their ending and prints each with `\n`.
    let trace = file(
        "file.trace.txt",
        "e: boom\r\n\tat a.b(SourceFile:1)\r\n\tat a.c(Unknown Source)",
    );
    let output = retrace(&[mapping.to_str().unwrap(), trace.to_str().unwrap()], None);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        concat!(
            "com.example.Failure: boom\n",
            "\tat com.example.Main.run(Main.java:42)\n",
            "\tat com.example.Main.run(Main.java)\n",
        )
    );
    assert_eq!(text(&output.stderr), "");
}

#[test]
fn reads_standard_input_and_supports_verbose_output() {
    let mapping = file("stdin.mapping.txt", MAPPING);
    let input = "\tat a.c(Unknown Source)\n\n \n";
    let output = retrace(&[mapping.to_str().unwrap()], Some(input));
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "Waiting for stack-trace input...\n\tat com.example.Main.run(Main.java)\n",
    );

    // Single-dash long options work as in R8.
    let output = retrace(
        &["-quiet", "-verbose", mapping.to_str().unwrap()],
        Some(input),
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        concat!(
            "\tat com.example.Main.void run(int)(Main.java)\n",
            "\t<OR> at com.example.Main.void run(java.lang.String)(Main.java)\n",
        )
    );
}

#[test]
fn reports_mapping_warnings_and_errors() {
    let future = file(
        "future.mapping.txt",
        "# {id: 'com.android.tools.r8.mapping', version: '9.0'}\na.B -> c:\n",
    );
    let output = retrace(&["--quiet", future.to_str().unwrap()], Some("c: x\n"));
    assert!(output.status.success());
    assert_eq!(text(&output.stdout), "a.B: x\n");
    assert_eq!(
        text(&output.stderr),
        "Warning: mapping line 1: unrecognized mapping version \"9.0\"\n"
    );

    let output = retrace(&["missing.mapping.txt"], Some(""));
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        text(&output.stderr),
        "Error: Could not find mapping file 'missing.mapping.txt'.\n"
    );

    let broken = file("broken.mapping.txt", "a.B -> c:\n    broken\n");
    let output = retrace(&["--quiet", broken.to_str().unwrap()], Some(""));
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).ends_with("mapping line 2: expected a mapping arrow\n"));

    let mapping = file("unsupported.mapping.txt", MAPPING);
    let output = retrace(&["--regex", "(.*)", mapping.to_str().unwrap()], Some(""));
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stderr), "Error: --regex is not supported\n");
}

#[test]
fn loads_only_the_trace_classes_on_request() {
    let mapping = file(
        "filtered.mapping.txt",
        "a.B -> c:\n    1:1:void run():7:7 -> d\nx.Y -> z:\n    not a valid member -> b\n",
    );
    let input = "\tat c.d(SourceFile:1)\n";
    let output = retrace(&["--quiet", mapping.to_str().unwrap()], Some(input));
    assert_eq!(output.status.code(), Some(1));

    // The invalid member belongs to a class that the trace does not use.
    let output = retrace(
        &["-quiet", "-trace-classes-only", mapping.to_str().unwrap()],
        Some(input),
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "\tat a.B.run(B.java:7)\n");
}

#[test]
fn prints_the_version() {
    for flag in ["-v", "--version"] {
        let output = retrace(&[flag], None);
        assert!(output.status.success());
        assert_eq!(
            text(&output.stdout),
            concat!("retrace ", env!("CARGO_PKG_VERSION"), "\n")
        );
    }
}
