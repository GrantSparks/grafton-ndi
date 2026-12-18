//! Build configuration for grafton-ndi.
//!
//! Dynamically loaded targets build without an NDI SDK: the vendored bindings in
//! `src/sys` describe the ABI and the runtime library is located when the
//! program runs. Nothing installed on the build machine changes which runtime a
//! program looks for. This script only
//!
//! * with the `advanced` feature, generates declarations for the Advanced-only
//!   headers of an installed Advanced SDK, which may not be redistributed;
//! * for statically linked Apple targets, selects, validates and links the
//!   vendor archive of the SDK in `NDI_SDK_DIR`, whose edition is the one the
//!   program runs.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

mod build_advanced;
mod build_apple;
// The bindings generator uses the licensed set and SDK probes that this
// consumer needs only with Advanced declarations or static linking.
#[allow(dead_code)]
mod build_support;

use build_support::{Sdk, StaticTarget};

fn main() {
    for path in [
        "build.rs",
        "build_support.rs",
        "build_apple.rs",
        "build_advanced.rs",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    for cfg in [
        "ndi_link_static",
        "ndi_has_advanced_header",
        "ndi_test_capture_permissions",
        "ndi_test_assertion_policy",
        "ndi_test_release_assertion",
        "ndi_test_receiver_proofs",
        "ndi_test_frame_source",
        "ndi_test_send_ownership",
        "ndi_test_send_ownership_control",
        "ndi_test_send_ownership_types",
        "ndi_test_packet_payload",
        "ndi_test_packet_payload_mutation",
        "ndi_test_descriptor_parts",
        "ndi_test_frames_privacy",
        "ndi_test_runtime_binding",
        "ndi_test_runtime_binding_control",
        "ndi_test_runtime_binding_privacy",
        "ndi_test_finder_snapshot_guard",
        "ndi_test_foreign_snapshot_guard",
        "ndi_test_file_late_drain",
        "ndi_test_file_late_drain_without_proof",
        "ndi_test_file_proofs",
        "ndi_test_file_proofs_discarded",
    ] {
        println!("cargo:rustc-check-cfg=cfg({cfg})");
    }
    for cfg in build_advanced::cfgs() {
        println!("cargo:rustc-check-cfg=cfg({cfg})");
    }

    let target = env::var("TARGET").expect("Cargo TARGET missing");
    let os = env::var("CARGO_CFG_TARGET_OS").expect("Cargo target OS missing");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").expect("Cargo target architecture missing");
    let abi = env::var("CARGO_CFG_TARGET_ABI").unwrap_or_default();
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR missing"));
    println!("cargo:rustc-env=GRAFTON_NDI_TARGET={target}");

    let links_statically = build_support::links_statically(&os);
    let static_target = links_statically.then(|| {
        build_support::static_target(&target, &os, &arch, &abi)
            .unwrap_or_else(|error| panic!("{error}"))
    });
    // Only the Advanced headers and a static archive come from an SDK; any
    // other build ignores whatever is installed, and the variables that
    // describe it.
    let needs_sdk = links_statically || cfg!(feature = "advanced");
    if needs_sdk {
        println!("cargo:rerun-if-env-changed=NDI_SDK_DIR");
    }
    if cfg!(feature = "advanced") {
        println!("cargo:rerun-if-changed=src/sys/advanced_tables.rs");
    }
    if links_statically {
        println!("cargo:rerun-if-changed=src/sys/declarations.rs");
        for name in build_support::static_deployment_variables() {
            println!("cargo:rerun-if-env-changed={name}");
        }
    }
    let sdk = if needs_sdk {
        Sdk::locate(env::var_os("NDI_SDK_DIR").as_deref().map(Path::new), &os)
            .unwrap_or_else(|error| panic!("{error}"))
    } else {
        None
    };
    if let Some(sdk) = &sdk {
        println!("cargo:rerun-if-changed={}", sdk.include_dir.display());
    }

    #[cfg(feature = "advanced")]
    let advanced_declarations = sdk
        .as_ref()
        .filter(|sdk| sdk.is_advanced())
        .map(|sdk| generate_advanced_bindings(sdk, &target, &out));
    #[cfg(not(feature = "advanced"))]
    let advanced_declarations: Option<String> = None;
    if advanced_declarations.is_none() {
        fs::write(
            out.join("ndi_advanced_selection.rs"),
            build_advanced::unavailable_selection(),
        )
        .expect("Write unavailable Advanced declarations");
    }
    if advanced_declarations.is_some() {
        println!("cargo:rustc-cfg=ndi_has_advanced_header");
    }

    if let Some(static_target) = static_target {
        let sdk = sdk.as_ref().unwrap_or_else(|| {
            panic!("{target} links the NDI SDK statically; set NDI_SDK_DIR to the Apple SDK")
        });
        link_static(sdk, static_target, advanced_declarations.as_deref(), &out);
    }
}

/// Select, validate and link the vendor archive, and write the static
/// provider's symbol map and edition.
fn link_static(sdk: &Sdk, target: &StaticTarget, advanced_declarations: Option<&str>, out: &Path) {
    let library =
        build_support::static_library(sdk, target, env::var_os("CARGO_FEATURE_FILE_IO").is_some())
            .unwrap_or_else(|error| panic!("{error}"));
    println!("cargo:rerun-if-changed={}", library.archive.display());
    let archive = build_apple::inspect(&library.archive, target.arch, target.platform)
        .unwrap_or_else(|error| panic!("Invalid Apple static SDK artifact: {error}"));

    let deployment_variable = target.deployment_variable;
    let floor = archive.deployment_floor;
    // An unset deployment target is left to the application's linker, which
    // rejects objects built for a newer OS than it targets.
    if let Ok(value) = env::var(deployment_variable) {
        if !deployment_target_at_least(&value, floor) {
            panic!(
                "{deployment_variable}={value} is invalid or below the selected SDK minimum {}.{}.{}",
                floor >> 16,
                (floor >> 8) & 255,
                floor & 255
            );
        }
    }

    println!("cargo:rustc-cfg=ndi_link_static");

    // Rust's static bundling accepts an ordinary archive, not a universal one.
    let thin_directory = out.join("ndi-static");
    fs::create_dir_all(&thin_directory).expect("Create selected Apple archive directory");
    let thin_archive = thin_directory.join(
        library
            .archive
            .file_name()
            .expect("Selected Apple archive filename"),
    );
    archive
        .write_thin(&thin_archive)
        .unwrap_or_else(|error| panic!("Materialize selected Apple static archive: {error}"));
    println!(
        "cargo:rustc-link-search=native={}",
        thin_directory.display()
    );
    println!("cargo:rustc-link-lib=static={}", library.link_name);
    for framework in [
        "AudioToolbox",
        "CoreFoundation",
        "CoreMedia",
        "CoreVideo",
        "Foundation",
        "VideoToolbox",
        "Accelerate",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    // Apple exposes DNS-SD through libSystem; no separate dns_sd library exists.
    for system_library in ["c++", "objc", "z"] {
        println!("cargo:rustc-link-lib=dylib={system_library}");
    }

    let vendored =
        fs::read_to_string("src/sys/declarations.rs").expect("Read vendored declarations");
    let mut declarations = vec![("crate::sys::declarations", vendored.as_str())];
    if let Some(advanced) = advanced_declarations {
        declarations.push(("crate::sys::advanced_declarations", advanced));
    }
    let symbols =
        build_support::static_symbol_map(&declarations, &archive.symbols, library.edition)
            .unwrap_or_else(|error| panic!("{error}"));
    fs::write(out.join("ndi_static_symbols.rs"), symbols).expect("Write static symbol map");
}

/// Whether `value` (`major[.minor[.patch]]`) is a valid version at or above
/// `floor`, packed as Mach-O encodes it.
fn deployment_target_at_least(value: &str, floor: u32) -> bool {
    let parts: Vec<Option<u32>> = value
        .split('.')
        .map(|part| part.parse().ok().filter(|&number: &u32| number <= 255))
        .collect();
    let [major, rest @ ..] = parts.as_slice() else {
        return false;
    };
    if rest.len() > 2 || parts.iter().any(Option::is_none) {
        return false;
    }
    let component = |index: usize| rest.get(index).copied().flatten().unwrap_or(0);
    ((major.unwrap_or(0) << 16) | (component(0) << 8) | component(1)) >= floor
}

/// Generate bindings for the headers of `sdk` that may not be redistributed:
/// types into `OUT_DIR/ndi_advanced.rs` and foreign functions into
/// `OUT_DIR/ndi_advanced_declarations.rs`. Returns the function declarations.
///
/// Common SDK types are not re-emitted: the generated code names them and the
/// including modules import the vendored bindings.
#[cfg(feature = "advanced")]
fn generate_advanced_bindings(sdk: &Sdk, target: &str, out: &Path) -> String {
    let clang_target = build_support::clang_target(target);
    // Only the compiler's own freestanding headers are visible, so no target
    // sysroot is needed. The SDK includes <string.h> without using it.
    let freestanding = out.join("ndi-freestanding");
    fs::create_dir_all(&freestanding)
        .and_then(|()| fs::write(freestanding.join("string.h"), ""))
        .expect("Create freestanding header directory");
    let mut builder = bindgen::Builder::default()
        .header_contents("wrapper.h", "#include <Processing.NDI.Advanced.h>\n")
        .clang_arg(format!("--target={clang_target}"))
        .clang_args(["-ffreestanding", "-nostdlibinc"])
        .clang_arg(format!("-I{}", freestanding.display()))
        .clang_arg(format!("-I{}", sdk.include_dir.display()))
        .derive_default(true)
        .allowlist_recursively(false)
        .formatter(bindgen::Formatter::None);
    // Restricted declarations stay on the build machine; only the Standard
    // generator may emit declarations from the licensed set into the repository.
    let headers =
        build_support::classify_headers(&sdk.include_dir).unwrap_or_else(|error| panic!("{error}"));
    for header in &headers.restricted {
        builder = builder.allowlist_file(build_support::header_pattern(header));
    }
    let generate = |codegen: bindgen::CodegenConfig, file: &str| {
        let bindings = builder
            .clone()
            .with_codegen_config(codegen)
            .generate()
            .unwrap_or_else(|error| {
                panic!("Unable to generate Advanced SDK bindings for {target}: {error}")
            })
            .to_string();
        // The static symbol scanner expects each `pub fn` to start on its own line.
        let bindings =
            prettyplease::unparse(&syn::parse_file(&bindings).expect("bindgen emitted valid Rust"));
        fs::write(out.join(file), &bindings).expect("Write Advanced SDK bindings");
        bindings
    };
    let types = generate(
        bindgen::CodegenConfig::all() - bindgen::CodegenConfig::FUNCTIONS,
        "ndi_advanced.rs",
    );
    let functions = generate(
        bindgen::CodegenConfig::FUNCTIONS,
        "ndi_advanced_declarations.rs",
    );
    let selection = build_advanced::selection(&types, &functions);
    for cfg in &selection.cfgs {
        println!("cargo:rustc-cfg={cfg}");
    }
    fs::write(out.join("ndi_advanced_selection.rs"), selection.source)
        .expect("Write Advanced declaration availability");
    functions
}
