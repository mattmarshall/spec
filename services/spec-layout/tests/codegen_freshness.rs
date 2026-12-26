//! Freshness gate for the checked-in tonic/prost output.
//!
//! `src/proto_gen.rs` is generated and committed so this crate needs no `build.rs`
//! and no protoc. The cost is that `proto/` and `src/proto_gen.rs` can disagree
//! without anything noticing: an edit to `proto/` alone is a silent no-op and the
//! crate keeps serving the old wire format. This test regenerates the code and
//! requires it to match the committed file, ignoring only the hand-written header.
//!
//! It needs protoc: `$PROTOC` (set by the Bazel target) or protoc on PATH.

use std::path::PathBuf;

/// The crate's directory: in the runfiles under Bazel (the test starts at the
/// workspace root there), the manifest directory under cargo.
fn crate_dir() -> PathBuf {
    if std::env::var_os("TEST_SRCDIR").is_some() {
        PathBuf::from("services/spec-layout")
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }
}

/// The hand-written banner at the top of `src/proto_gen.rs`, which prost does not
/// emit. Kept out of the comparison so the file can carry its own provenance note.
const HEADER_LINES: usize = 5;

#[test]
fn committed_codegen_matches_the_protos() {
    let crate_dir = crate_dir();
    let tmp = std::env::var_os("TEST_TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let out_dir = tmp.join(format!("spec-layout-codegen-{}", std::process::id()));
    std::fs::create_dir_all(&out_dir).expect("create temp out dir");

    let proto = crate_dir.join("proto");
    tonic_build::configure()
        .build_server(true)
        .build_client(false)
        .out_dir(&out_dir)
        .compile_protos(
            &[
                proto.join("fastverk/plugin/v1/nav_tree.proto"),
                proto.join("fastverk/plugin/v1/layout_service.proto"),
            ],
            &[proto],
        )
        .expect("tonic_build failed: this test needs protoc, from $PROTOC or PATH");

    let regenerated = std::fs::read_to_string(out_dir.join("fastverk.plugin.v1.rs"))
        .expect("regenerated fastverk.plugin.v1.rs");
    let committed =
        std::fs::read_to_string(crate_dir.join("src/proto_gen.rs")).expect("src/proto_gen.rs");

    let committed_body: String = committed
        .lines()
        .skip(HEADER_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    let regenerated_body = regenerated.trim_end().to_string();

    if committed_body.trim_end() != regenerated_body {
        // Report the first divergence rather than dumping 500 lines.
        let a: Vec<&str> = committed_body.lines().collect();
        let b: Vec<&str> = regenerated_body.lines().collect();
        let first = (0..a.len().max(b.len()))
            .find(|&i| a.get(i) != b.get(i))
            .unwrap_or(0);
        panic!(
            "src/proto_gen.rs is STALE with respect to proto/.\n\n\
             First divergence at line {} (after the {}-line header):\n  \
             committed:   {:?}\n  regenerated: {:?}\n\n\
             committed body = {} lines, regenerated = {} lines\n\n\
             Regenerate with the tonic_build configuration in this test, keep the\n\
             {}-line header, and paste the generated body beneath it.\n\n\
             The fastverk console is the client of this contract, so a change to\n\
             proto/ has to be made there too.",
            first + 1 + HEADER_LINES,
            HEADER_LINES,
            a.get(first).unwrap_or(&"<eof>"),
            b.get(first).unwrap_or(&"<eof>"),
            a.len(),
            b.len(),
            HEADER_LINES,
        );
    }
}
