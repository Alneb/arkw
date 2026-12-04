//! Build the C++ shim and link libxapian **statically**, so the release binary
//! carries Xapian inside it (the user's requirement: one self-contained binary).
//!
//! Where libxapian.a comes from, in order:
//!   1. `$XAPIAN_PREFIX` (CI and the container build set this);
//!   2. `<workspace>/.deps/xapian` (local dev default).
//!
//! Both are produced by `docs/scripts/build-xapian.sh`. We deliberately do NOT
//! fall back to a system libxapian: a silent dynamic link would break the
//! "self-contained binary" guarantee without anyone noticing.
//!
//! libstdc++: linked statically when the toolchain ships `libstdc++.a`
//! (`ARKW_STATIC_STDCXX=auto`, default), so the binary needs only glibc.
//! `ARKW_STATIC_STDCXX=1` makes its absence a hard error (CI release builds);
//! `=0` forces the dynamic libstdc++.so.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=shim/shim.cc");
    println!("cargo:rerun-if-env-changed=XAPIAN_PREFIX");
    println!("cargo:rerun-if-env-changed=ARKW_STATIC_STDCXX");

    let prefix = xapian_prefix();
    let lib = prefix.join("lib");
    if !lib.join("libxapian.a").exists() {
        panic!(
            "\n\nlibxapian.a not found in {}.\nBuild it once with:  bash docs/scripts/build-xapian.sh\n\
             (or point XAPIAN_PREFIX at a prefix built by that script)\n\n",
            lib.display()
        );
    }
    println!(
        "cargo:rerun-if-changed={}",
        lib.join("libxapian.a").display()
    );

    let cxx_static = static_stdcxx();
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .file("shim/shim.cc")
        .include(prefix.join("include"))
        .warnings(true);
    if cxx_static.is_some() {
        // We link libstdc++ ourselves (statically) below.
        build.cpp_link_stdlib(None);
    }
    build.compile("arkw_xapian_shim");

    // Order matters for static archives: shim → xapian → stdc++ (→ z, emitted
    // by libz-sys, a dependency, hence placed after us by rustc).
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=xapian");
    if let Some(dir) = cxx_static {
        println!("cargo:rustc-link-search=native={}", dir.display());
        println!("cargo:rustc-link-lib=static=stdc++");
    }
}

fn xapian_prefix() -> PathBuf {
    if let Some(p) = std::env::var_os("XAPIAN_PREFIX") {
        return PathBuf::from(p);
    }
    // CARGO_MANIFEST_DIR = <ws>/crates/xapian-sys
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    manifest.join("../../.deps/xapian")
}

/// Directory containing `libstdc++.a` if we should link it statically.
fn static_stdcxx() -> Option<PathBuf> {
    let mode = std::env::var("ARKW_STATIC_STDCXX").unwrap_or_else(|_| "auto".into());
    if mode == "0" {
        return None;
    }
    let found = find_libstdcxx_a();
    match (mode.as_str(), &found) {
        ("1", None) => panic!(
            "ARKW_STATIC_STDCXX=1 but libstdc++.a was not found \
             (Fedora: libstdc++-static; Debian/Ubuntu: part of libstdc++-<ver>-dev)"
        ),
        (_, None) => println!(
            "cargo:warning=libstdc++.a not found; linking libstdc++ dynamically \
             (install libstdc++-static for a fully self-contained binary)"
        ),
        _ => {}
    }
    found
}

/// Ask the C++ compiler where its libstdc++.a lives. `-print-file-name` echoes
/// the bare name back when the file does not exist, hence the absolute check.
fn find_libstdcxx_a() -> Option<PathBuf> {
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let out = Command::new(cxx)
        .arg("-print-file-name=libstdc++.a")
        .output()
        .ok()?;
    let p = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    (p.is_absolute() && p.exists())
        .then(|| p.parent().map(Path::to_path_buf))
        .flatten()
}
