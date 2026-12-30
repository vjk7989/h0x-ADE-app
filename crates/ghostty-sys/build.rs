//! Builds libghostty-vt from vendor/ghostty with Zig and generates bindings from its headers.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SOURCES: [&str; 6] = ["src", "build.zig", "build.zig.zon", "include", "pkg", "vendor"];

// Widening without reflow could leave the cursor or viewport pin on a page
// that no longer exists (ghostty-org/ghostty@1b8b3f55b). Until the submodule
// pin has that fix, the build applies it to a copy of the source.
const FAULTY: &str = r#"        const src_rows = page.rows.ptr(page.memory)[0..len];
        const dst_rows = prev_page.rows.ptr(prev_page.memory)[prev_page.size.rows..];
        for (dst_rows, src_rows) |*dst_row, *src_row| {
            prev_page.size.rows += 1;
            copied += 1;
            prev_page.cloneRowFrom(
                page,
                dst_row,
                src_row,
            ) catch {
                // If an error happens, we undo our row copy and break out
                // into creating a new page.
                prev_page.size.rows -= 1;
                copied -= 1;
                break :prev;
            };
        }

        assert(copied == len);
        assert(prev_page.size.rows <= prev_page.capacity.rows);

        // Remap any tracked pins that pointed to rows we just copied to prev.
        const pin_keys = self.tracked_pins.keys();
        for (pin_keys) |p| {
            if (p.node != chunk.node or p.y >= len) continue;
            p.node = prev_node;
            p.y += prev_page.size.rows - len;
"#;
const FIXED: &str = r#"        const prev_start = prev_page.size.rows;
        const src_rows = page.rows.ptr(page.memory)[0..len];
        const dst_rows = prev_page.rows.ptr(prev_page.memory)[prev_start..];
        for (dst_rows, src_rows) |*dst_row, *src_row| {
            prev_page.size.rows += 1;
            prev_page.cloneRowFrom(
                page,
                dst_row,
                src_row,
            ) catch {
                // If an error happens, we undo this row's partial copy
                // and stop. The rows copied so far stay in prev and the
                // rest go into new pages below. The retired row must be
                // left in the default state (see resetRow).
                prev_page.resetRow(dst_row);
                prev_page.size.rows -= 1;
                break;
            };
            copied += 1;
        }

        assert(copied <= len);
        assert(prev_page.size.rows <= prev_page.capacity.rows);

        // Remap any tracked pins that pointed to rows we just copied to
        // prev. This must also run when the copy stopped early, since the
        // loop below only remaps the rows it copies and the source page
        // is destroyed at the end.
        const pin_keys = self.tracked_pins.keys();
        for (pin_keys) |p| {
            if (p.node != chunk.node or p.y >= copied) continue;
            p.node = prev_node;
            p.y += prev_start;
"#;

// Zig builds for the machine it runs on unless told otherwise: its CPU's
// newest instructions, which crash older CPUs, and never another target's.
fn zig_target(target: &str) -> &'static str {
    match target {
        "x86_64-unknown-linux-gnu" => "x86_64-linux-gnu",
        "aarch64-unknown-linux-gnu" => "aarch64-linux-gnu",
        "x86_64-apple-darwin" => "x86_64-macos",
        "aarch64-apple-darwin" => "aarch64-macos",
        "x86_64-pc-windows-msvc" => "x86_64-windows-msvc",
        "aarch64-pc-windows-msvc" => "aarch64-windows-msvc",
        other => panic!("ghostty-sys: no Zig target for {other}"),
    }
}

/// Copies what Zig builds from `from` to `to` and applies the fix there: the
/// submodule stays clean.
fn patched_copy(from: &Path, to: &Path) {
    if to.exists() {
        fs::remove_dir_all(to).unwrap();
    }
    fs::create_dir_all(to).unwrap();
    for path in SOURCES {
        copy_tree(&from.join(path), &to.join(path)).unwrap();
    }
    let file = to.join("src/terminal/PageList.zig");
    let text = fs::read_to_string(&file).unwrap();
    assert!(
        text.matches(FAULTY).count() == 1,
        "the resize fix in build.rs no longer matches vendor/ghostty: if the pin now has ghostty 1b8b3f55b, remove it"
    );
    fs::write(&file, text.replace(FAULTY, FIXED)).unwrap();
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest
        .join("../../vendor/ghostty")
        .canonicalize()
        .expect("vendor/ghostty missing: run `git submodule update --init --depth 1`");
    // Windows' canonical form is `\\?\C:\...`, which clang can't resolve includes against.
    let src = PathBuf::from(src.to_string_lossy().trim_start_matches(r"\\?\").to_owned());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    for path in SOURCES {
        println!("cargo:rerun-if-changed={}", src.join(path).display());
    }
    println!("cargo:rerun-if-env-changed=ZIG");
    // Cargo runs this again only after a change, so the copy is made afresh.
    let staged = out.join("ghostty");
    patched_copy(&src, &staged);

    let zig = std::env::var("ZIG").unwrap_or_else(|_| "zig".into());
    let status = Command::new(&zig)
        .current_dir(&staged)
        // Zig's packages stay next to the submodule: no second download and no
        // longer paths.
        .env("ZIG_LOCAL_PKG_DIR", src.join("zig-pkg"))
        .arg("build")
        // The copy has no `.git`, so git would answer for our repository (and a
        // release tag there stops the build). libghostty-vt's own version is fixed.
        .arg("-Dversion-string=0.0.0")
        // Only the static library is linked. Ghostty builds the xcframework whenever it finds
        // xcodebuild, and with only the Command Line Tools /usr/bin/xcodebuild exists but fails.
        .args(["-Demit-lib-vt", "-Demit-xcframework=false", "-Doptimize=ReleaseFast"])
        .arg(format!("-Dtarget={}", zig_target(&std::env::var("TARGET").unwrap())))
        .arg("--prefix")
        .arg(out.join("zig-out"))
        .arg("--cache-dir")
        .arg(out.join("zig-cache"))
        .status()
        .unwrap_or_else(|e| panic!("cannot run {zig:?} (Zig 0.17 required): {e}"));
    assert!(status.success(), "zig build of libghostty-vt failed: {status}");

    // Only the static archive in the search path, so the linker can't pick the shared one.
    let lib = out.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        std::fs::copy(out.join("zig-out/lib/ghostty-vt-static.lib"), lib.join("ghostty-vt.lib")).unwrap();
    } else {
        std::fs::copy(out.join("zig-out/lib/libghostty-vt.a"), lib.join("libghostty-vt.a")).unwrap();
    }
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=ghostty-vt");

    // libclang without a full clang install lacks its builtin headers; Zig ships the same ones.
    let zig_env = Command::new(&zig).arg("env").output().expect("zig env");
    let zig_env = String::from_utf8_lossy(&zig_env.stdout);
    let zig_lib = zig_env
        .lines()
        .find_map(|l| l.trim().strip_prefix(".lib_dir = \""))
        .and_then(|l| l.strip_suffix("\","))
        .expect("zig env has no lib_dir");

    let include = src.join("include");
    let mut builder = bindgen::Builder::default()
        .header(include.join("ghostty/vt.h").to_string_lossy())
        .clang_arg(format!("-I{}", include.display()));
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        // Apple's libclang has its builtin headers but needs the SDK for the C
        // library (Zig's builtin headers clash with it there).
        if let Ok(sdk) = Command::new("xcrun").args(["--show-sdk-path"]).output() {
            builder = builder.clang_arg(format!("-isysroot{}", String::from_utf8_lossy(&sdk.stdout).trim()));
        }
    } else if Command::new("clang").arg("--version").output().is_err() {
        // With a clang installed, bindgen asks it for its own builtin headers,
        // which match its libclang; Zig's newer ones break older ones (Ubuntu
        // 22.04's clang 14 can't parse them).
        builder = builder.clang_arg(format!("-isystem{zig_lib}/include"));
    }
    builder
        .allowlist_function("ghostty_.*")
        .allowlist_type("Ghostty.*")
        .allowlist_var("GHOSTTY_.*")
        .prepend_enum_name(false)
        .derive_default(true)
        .layout_tests(false)
        .generate()
        .expect("bindgen failed on ghostty/vt.h")
        .write_to_file(out.join("bindings.rs"))
        .unwrap();
}
