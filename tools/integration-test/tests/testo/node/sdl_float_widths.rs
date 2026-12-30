use integration_test::{cli_command, rust_binary};

#[test]
#[mantra_macros::req_test("defra.cli.sdl.float_widths")]
fn generated_fields_and_mutation_inputs_preserve_float_widths() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.graphql");
    std::fs::write(
        &path,
        "type Sample { small: Float32 large: Float64 other: Float series: [Float32!] }
         type More { measures: [Float32!] total: Float64 }",
    )
    .unwrap();
    let output = cli_command(rust_binary())
        .args(["sdl", "generate"])
        .arg(path)
        .args(["-o", "-"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}: {}",
        integration_test::scenario_id!(),
        String::from_utf8_lossy(&output.stderr)
    );
    let sdl = String::from_utf8(output.stdout).unwrap();
    for (name, series) in [
        ("type Sample", "[Float32!]"),
        ("input CreateSampleInput", "[Float32]"),
        ("input UpdateSampleInput", "[Float32]"),
    ] {
        let (_, body) = sdl.split_once(&format!("{name} {{")).unwrap();
        let (fields, _) = body.split_once('}').unwrap();
        for (field, kind) in [
            ("small", "Float32"),
            ("large", "Float64"),
            ("other", "Float64"),
            ("series", series),
        ] {
            let expected = format!("{field}: {kind}");
            assert!(
                fields.lines().any(|line| line.trim() == expected),
                "{name} lacks {expected}: {fields}"
            );
        }
    }
    for scalar in ["scalar Float32", "scalar Float64"] {
        assert_eq!(
            sdl.lines().filter(|line| line.trim() == scalar).count(),
            1,
            "{scalar}"
        );
    }
}
