/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

use super::*;

mod broken_crate;
mod buffers;
mod cache_and_workspace;
mod cas_and_owner_bounds;
mod cfg_and_features;
mod extra_library;
mod fields;
mod fn_sigs;
mod generated;
mod generics;
mod impls;
mod import_groups;
mod lang_items;
mod macro_defs;
mod names_in_macros;
mod names_like_the_crate;
mod notes;
mod self_variant_paths;
mod supertrait_and_impl_links;
mod sysroot_core;
mod trait_fn_paths;
mod unit_identity;
mod uses_and_vis;
mod variant_fields;
mod written_names;

#[test]
fn cargo_response_file_preserves_unit_and_features_for_metadata() {
    let path = std::env::temp_dir().join(format!("ridx cargo-argfile-{}", std::process::id()));
    let mut args = vec!["rustc".to_string(), format!("@{}", path.display())];
    fs::write(&path, "--crate-name\nexample\n--emit=dep-info,metadata\n-C\nextra-filename=-abc\n-Z\ncodegen-backend=cranelift\n--cfg\nfeature=\"Name+With Space\"\n").unwrap();
    expand_cargo_args(&mut args);
    fs::remove_file(path).unwrap();
    metadata_backend(&mut args);
    assert_eq!(extract_target_disambiguator(&args).as_deref(), Some("-abc"));
    assert_eq!(&args[7..], ["codegen-backend=llvm", "--cfg", "feature=\"Name+With Space\""]);
}

#[test]
fn cranelift_is_replaced_only_for_metadata_checks() {
    let rewrite = |s: &str| {
        let mut args: Vec<_> = s.split_whitespace().map(str::to_owned).collect();
        metadata_backend(&mut args);
        args.join(" ")
    };
    assert_eq!(rewrite("rustc --emit=dep-info,metadata -Z codegen-backend=cranelift"), "rustc --emit=dep-info,metadata -Z codegen-backend=llvm");
    assert_eq!(rewrite("rustc -Zcodegen-backend=cranelift --emit metadata"), "rustc -Zcodegen-backend=llvm --emit metadata");
    for args in [
        "rustc --emit=metadata,link -Z codegen-backend=cranelift",
        "rustc --emit=metadata --emit=obj -Zcodegen-backend=cranelift",
        "rustc --emit=metadata -Zcodegen-backend=custom",
        "rustc -Zcodegen-backend=cranelift",
    ] {
        assert_eq!(rewrite(args), args);
    }
}

#[test]
fn test_map_def_kind() {
    assert_eq!(map_def_kind(hir::def::DefKind::Mod), RDefKind::Mod);
    assert_eq!(map_def_kind(hir::def::DefKind::Struct), RDefKind::Struct);
    assert_eq!(map_def_kind(hir::def::DefKind::Union), RDefKind::Union);
    assert_eq!(map_def_kind(hir::def::DefKind::Enum), RDefKind::Enum);
    assert_eq!(map_def_kind(hir::def::DefKind::Variant), RDefKind::Variant);
    assert_eq!(map_def_kind(hir::def::DefKind::Trait), RDefKind::Trait);
    assert_eq!(map_def_kind(hir::def::DefKind::TyAlias), RDefKind::TyAlias);
    assert_eq!(map_def_kind(hir::def::DefKind::ForeignTy), RDefKind::ForeignTy);
    assert_eq!(map_def_kind(hir::def::DefKind::TraitAlias), RDefKind::TraitAlias);
    assert_eq!(map_def_kind(hir::def::DefKind::AssocTy), RDefKind::AssocTy);
    assert_eq!(map_def_kind(hir::def::DefKind::TyParam), RDefKind::TyParam);
    assert_eq!(map_def_kind(hir::def::DefKind::Fn), RDefKind::Fn);
    assert_eq!(map_def_kind(hir::def::DefKind::Const), RDefKind::Const);
    assert_eq!(map_def_kind(hir::def::DefKind::ConstParam), RDefKind::ConstParam);
    assert_eq!(map_def_kind(hir::def::DefKind::Static { mutability: hir::Mutability::Not, safety: hir::Safety::Safe, nested: false }), RDefKind::Static);
    assert_eq!(map_def_kind(hir::def::DefKind::Ctor(hir::def::CtorOf::Struct, hir::def::CtorKind::Fn)), RDefKind::StructCtor);
    assert_eq!(map_def_kind(hir::def::DefKind::Ctor(hir::def::CtorOf::Variant, hir::def::CtorKind::Fn)), RDefKind::VariantCtor);
    assert_eq!(map_def_kind(hir::def::DefKind::AssocFn), RDefKind::AssocFn);
    assert_eq!(map_def_kind(hir::def::DefKind::AssocConst), RDefKind::AssocConst);
    assert_eq!(map_def_kind(hir::def::DefKind::Macro(rustc_span::hygiene::MacroKind::Bang.into())), RDefKind::Macro);
    assert_eq!(map_def_kind(hir::def::DefKind::ExternCrate), RDefKind::ExternCrate);
    assert_eq!(map_def_kind(hir::def::DefKind::Use), RDefKind::Use);
    assert_eq!(map_def_kind(hir::def::DefKind::ForeignMod), RDefKind::ForeignMod);
    assert_eq!(map_def_kind(hir::def::DefKind::AnonConst), RDefKind::AnonConst);
    assert_eq!(map_def_kind(hir::def::DefKind::OpaqueTy), RDefKind::OpaqueTy);
    assert_eq!(map_def_kind(hir::def::DefKind::Field), RDefKind::Field);
    assert_eq!(map_def_kind(hir::def::DefKind::LifetimeParam), RDefKind::LifetimeParam);
    assert_eq!(map_def_kind(hir::def::DefKind::GlobalAsm), RDefKind::GlobalAsm);
    assert_eq!(map_def_kind(hir::def::DefKind::Impl { of_trait: false }), RDefKind::Impl);
    assert_eq!(map_def_kind(hir::def::DefKind::Closure), RDefKind::Closure);
    assert_eq!(map_def_kind(hir::def::DefKind::SyntheticCoroutineBody), RDefKind::Other);
}

#[test]
fn test_extract_target_disambiguator() {
    assert_eq!(extract_target_disambiguator(&["-Cextra-filename=123".to_string()]), Some("123".to_string()));
    assert_eq!(extract_target_disambiguator(&["-C".to_string(), "extra-filename=456".to_string()]), Some("456".to_string()));
    assert_eq!(extract_target_disambiguator(&["--crate-type=lib".to_string()]), Some("_lib".to_string()));
    assert_eq!(extract_target_disambiguator(&["--crate-type".to_string(), "bin".to_string()]), Some("_bin".to_string()));
    assert_eq!(extract_target_disambiguator(&["-Cextra-filename=".to_string()]), None);
    assert_eq!(extract_target_disambiguator(&["-C".to_string(), "extra-filename=".to_string()]), None);
    assert_eq!(extract_target_disambiguator(&["--crate-type=".to_string()]), None);
    assert_eq!(extract_target_disambiguator(&["--crate-type".to_string(), "".to_string()]), Some("_".to_string()));
    assert_eq!(extract_target_disambiguator(&["rustc".to_string()]), None);
}

#[test]
fn test_hash_helpers() {
    assert_eq!(hash_directory_contents(Path::new("/nonexistent_dir")), None);
    assert_eq!(hash_file_contents(Path::new("/nonexistent_file")), None);

    let temp_dir = std::env::temp_dir().join(format!("ridx_hash_test_{}", std::process::id()));
    let _ = fs::create_dir_all(&temp_dir);
    let f1 = temp_dir.join("a.txt");
    let _ = fs::write(&f1, b"hello");
    assert!(hash_file_contents(&f1).is_some());
    assert!(hash_directory_contents(&temp_dir).is_some());
    let _ = fs::remove_dir_all(&temp_dir);
}

/// The key of a dependency that is compiled against none and has no build script.
fn dependency_key(krate: (&str, &str), disambiguator: Option<&str>, manifest_dir: &Path, compiler_args: &[String], driver_hash: u64) -> String {
    let inputs = DependencyInputs { compiler_args, driver_hash, key_of: &|_| None, decided: &Default::default() };
    dependency_unit_key(krate.0, krate.1, disambiguator, Some(manifest_dir), &inputs)
}

#[test]
fn the_key_of_a_dependency_tells_what_it_was_compiled_from() {
    let temp_dir = std::env::temp_dir().join(format!("ridx_key_test_{}", std::process::id()));
    let args = |build: &str, name: &str| {
        let library = temp_dir.join(build).join(format!("lib{name}.rmeta"));
        vec!["--target=aarch64-apple-darwin".to_string(), "--cfg=feat_a".to_string(), "--extern".to_string(), format!("dep={}", library.display()), "--extern=plain".to_string()]
    };
    // The library has the path of its build in it.
    for build in ["one", "two"] {
        fs::create_dir_all(temp_dir.join(build)).unwrap();
        ["dep", "unknown"].iter().for_each(|name| fs::write(temp_dir.join(build).join(format!("lib{name}.rmeta")), build).unwrap());
    }
    let key = |version: &str, args: &[String], unit: &str, made: &[(&str, u64)]| {
        let key_of = |library: &Path| library.file_stem().is_some_and(|stem| stem == "libdep").then(|| unit.to_string());
        let decided = made.iter().map(|(file, hash)| (file.to_string(), *hash)).collect();
        dependency_unit_key("krate", version, Some("-abc"), Some(Path::new("/path")), &DependencyInputs { compiler_args: args, driver_hash: 1, key_of: &key_of, decided: &decided })
    };
    let made = [("made.rs", 7)];
    let first = key("0.1.0", &args("one", "dep"), "unit", &made);
    assert_eq!(first.len(), 16);
    assert_eq!(first, key("0.1.0", &args("two", "dep"), "unit", &made), "the same in another directory");
    assert_ne!(first, key("0.2.0", &args("one", "dep"), "unit", &made), "another version");
    assert_ne!(first, key("0.1.0", &args("one", "dep"), "other", &made), "against another build of the dependency");
    assert_ne!(first, key("0.1.0", &args("one", "dep"), "unit", &[("made.rs", 8)]), "with another text of its build script");
    assert_ne!(first, key("0.1.0", &args("one", "dep"), "unit", &[]), "with none");
    // A library whose key is not known counts by its contents.
    assert_ne!(key("0.1.0", &args("one", "unknown"), "unit", &made), key("0.1.0", &args("two", "unknown"), "unit", &made));
    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn the_options_of_a_unit_keep_their_order() {
    let options = |features: [&str; 2]| options_of(&features.map(|feature| format!("-Ctarget-feature={feature}")));
    assert_ne!(options(["+sse3", "-sse3"]), options(["-sse3", "+sse3"]));
}

/// One driver test at a time. A test that fails holding it does not fail the rest: on the first Windows run one
/// failure turned the 23 tests after it into `PoisonError`s that said nothing of their own.
static DRIVER_TEST_LOCK: TestLock = TestLock(std::sync::Mutex::new(()));

struct TestLock(std::sync::Mutex<()>);

impl TestLock {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ()>, std::convert::Infallible> {
        Ok(self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }
}

/// The line and column of a position counted within its line are those `lookup_char_pos` gives, at every char of a
/// text with multibyte chars before the line and on it, and at its end.
#[test]
fn test_line_and_col_agree_with_lookup_char_pos() {
    rustc_span::create_default_session_globals_then(|| {
        let sm = rustc_span::source_map::SourceMap::new(rustc_span::source_map::FilePathMapping::empty());
        let text = "// комментарий: ё, 😀\nfn f() { let имя = \"é\"; }\n\n  x.push(1); // ещё\nlast".to_string();
        let sf = sm.new_source_file(rustc_span::FileName::Custom("t.rs".into()), text.clone());
        for i in text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len())) {
            let pos = sf.start_pos + rustc_span::BytePos(i as u32);
            let loc = sm.lookup_char_pos(pos);
            let (file, line, col) = crate::span_and_kind::line_and_col(&sm, pos);
            assert_eq!((&file.name, line, col), (&loc.file.name, loc.line, loc.col.0), "at byte {i}");
        }
    });
}

#[test]
fn test_run_driver_queries() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();
    let _ = run_driver(vec!["ridx-driver".into(), "--version".into()]);
    let _ = run_driver(vec!["ridx-driver".into(), "--help".into()]);
    let _ = run_driver(vec!["ridx-driver".into(), "-vV".into()]);
    let _ = run_driver(vec!["ridx-driver".into(), "-V".into()]);
    let _ = run_driver(vec!["ridx-driver".into(), "-h".into()]);
    let _ = run_driver(vec!["ridx-driver".into(), "--print".into(), "cfg".into()]);
    let _ = run_driver(vec!["ridx-driver".into(), "--print=cfg".into()]);
    let _ = run_driver(vec!["ridx-driver".into(), "foo-driver".into(), "rustc".into(), "--version".into()]);
    let _ = run_driver(vec!["ridx-driver".into(), "--crate-name".into(), "build_script_build".into()]);
    let _ = run_driver(vec!["ridx-driver".into(), "rustc".into(), "--crate-name".into(), "build_script_main".into()]);
}

#[test]
fn test_driver_index_compilation() {
    let _lock = DRIVER_TEST_LOCK.lock().unwrap();

    let temp_dir = std::env::temp_dir().join(format!("ridx_driver_compile_test_{}", std::process::id()));
    let _ = fs::create_dir_all(&temp_dir);
    let src_file = temp_dir.join("lib.rs");
    let code = r#"
pub mod sub {
    pub fn sub_fn() -> i32 { 42 }
}
pub struct Point { pub x: i32, pub y: i32 }
pub struct TuplePt(pub i32, pub i32);
pub enum Status { Active, Inactive(u32), Detailed { code: u8 } }
pub union RawVal { pub f: f32, pub u: u32 }
pub trait Greeter {
    type Output;
    const GREETING: &'static str = "hi";
    fn greet(&self) -> String;
    fn default_greeting(&self) -> &'static str { Self::GREETING }
}
impl Greeter for Point {
    type Output = String;
    fn greet(&self) -> String { format!("{}:{}", self.x, self.y) }
}
pub const C: i32 = 123;
pub static S: &str = "abc";
pub type Pt = Point;
macro_rules! my_add {
    ($a:expr, $b:expr) => { $a + $b };
}
pub fn compute<T: Greeter>(p: &Point, g: &T) -> i32 {
    let mut val = my_add!(p.x, p.y) + C;
    let tp = TuplePt(1, 2);
    val += tp.0 + tp.1;
    let cl = |a: i32| a * 2;
    val += cl(sub::sub_fn());
    let _ = g.greet();
    let _ = g.default_greeting();
    let st = Status::Detailed { code: 7 };
    match st {
        Status::Active => 1,
        Status::Inactive(n) => n as i32,
        Status::Detailed { code } => code as i32,
    };
    val
}
"#;
    fs::write(&src_file, code).unwrap();
    let out_dir = temp_dir.join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let rmeta_file = temp_dir.join("libtest_sample.rmeta");

    let sysroot = std::process::Command::new("rustc").args(["--print", "sysroot"]).output().unwrap();
    let sysroot_str = String::from_utf8_lossy(&sysroot.stdout).trim().to_string();

    let args = vec![
        "rustc".to_string(),
        src_file.to_str().unwrap().to_string(),
        "--crate-name".to_string(),
        "test_sample".to_string(),
        "--crate-type".to_string(),
        "lib".to_string(),
        "--emit=metadata".to_string(),
        "-o".to_string(),
        rmeta_file.to_str().unwrap().to_string(),
        "--sysroot".to_string(),
        sysroot_str,
    ];

    let _ = run_driver_with_env(args, DriverEnv::for_test(&out_dir));

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_a_capped_non_primary_compilation_is_a_dependency_wherever_its_sources_live() {
    use crate::metadata::built_as_non_local_package;
    let args = |extra: &[&str]| ["--crate-name", "zstd", "src/lib.rs"].iter().chain(extra).map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(built_as_non_local_package(args(&["--cap-lints", "allow"]), false), "a source-cache dependency");
    assert!(built_as_non_local_package(args(&["--cap-lints=warn"]), false));
    assert!(!built_as_non_local_package(args(&["--cap-lints", "allow"]), true), "a workspace member selected for the build");
    assert!(!built_as_non_local_package(args(&[]), false), "a local path package keeps its lints");
}
