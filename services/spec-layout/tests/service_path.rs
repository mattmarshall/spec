//! Pins the gRPC service path — the property the whole incremental migration rests on.
//!
//! A gRPC method path is `/<package>.<Service>/<Method>`, so renaming the package to
//! `fastverk.plugin.v1` gives migrated plugins a path an unmigrated plugin does not
//! answer. That is what lets the shell probe per plugin and fall back on
//! UNIMPLEMENTED instead of coordinating a fleet-wide flag day across ~9 repos that
//! ship independently.
//!
//! It also has to be the RENAMED path that is probed, not canonical. Canonical
//! `meridian.ui.v1.LayoutService` and this crate's pre-0.1.0 mirror share the
//! IDENTICAL path, and the mirror's divergence is in the request message body
//! (transposed field numbers), not the path. So an unmigrated plugin answers a
//! canonical call rather than rejecting it — returning garbage with no signal.
//! Probing canonical would be silently unsafe; probing this path is loud and safe.
//!
//! If this test fails, the migration story is broken even if everything compiles.

/// Every method the server routes, as it appears on the wire.
fn served_paths() -> Vec<String> {
    let generated = include_str!("../src/proto_gen.rs");
    generated
        .match_indices("\"/")
        .filter_map(|(i, _)| {
            let rest = &generated[i + 1..];
            let end = rest.find('"')?;
            let path = &rest[..end];
            path.contains("LayoutService/").then(|| path.to_string())
        })
        .collect()
}

#[test]
fn every_method_is_served_under_the_fastverk_package() {
    let paths = served_paths();
    assert!(
        !paths.is_empty(),
        "no LayoutService paths found in the generated code"
    );

    for p in &paths {
        assert!(
            p.starts_with("/fastverk.plugin.v1.LayoutService/"),
            "method served under an unexpected package: {p}",
        );
    }
}

#[test]
fn nothing_is_served_under_the_canonical_meridian_package() {
    // The point of 0.1.0. While ANY method here answers on the canonical path, a
    // canonical client cannot tell this server apart from a conformant one, and the
    // transposed request fields corrupt silently in both directions.
    let offenders: Vec<_> = served_paths()
        .into_iter()
        .filter(|p| p.starts_with("/meridian.ui.v1."))
        .collect();

    assert!(
        offenders.is_empty(),
        "these still claim meridian.ui.v1, which this crate does not implement \
         faithfully (transposed request field numbers): {offenders:?}",
    );
}

#[test]
fn the_full_method_set_is_present() {
    // Guards against a rename that accidentally drops a method — the probe would
    // still succeed and the shell would conclude "migrated" for a plugin that then
    // fails on the missing RPC.
    let paths = served_paths();
    for m in [
        "GetNavTree",
        "GetPanel",
        "GetView",
        "WatchNavTree",
        "WatchView",
    ] {
        assert!(
            paths.iter().any(|p| p.ends_with(&format!("/{m}"))),
            "missing method {m}; served: {paths:?}",
        );
    }
}
