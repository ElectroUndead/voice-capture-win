use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const VENDOR: &str = "vendor/sherpa-onnx-win-x64";
const DLLS: [&str; 3] = [
    "sherpa-onnx-c-api.dll",
    "onnxruntime.dll",
    "onnxruntime_providers_shared.dll",
];

fn main() {
    println!("cargo:rerun-if-changed=native/sherpa_shim.c");
    println!("cargo:rerun-if-changed={VENDOR}/include/sherpa-onnx/c-api/c-api.h");

    let vendor = Path::new(VENDOR);
    let lib = vendor.join("lib");
    if !lib.join("sherpa-onnx-c-api.lib").exists() {
        panic!(
            "sherpa-onnx Windows binaries are missing: run `pwsh -File scripts/fetch-sherpa.ps1` \
             (expected them in {})",
            lib.display()
        );
    }

    cc::Build::new()
        .file("native/sherpa_shim.c")
        .include(vendor.join("include"))
        .include(vendor.join("include/sherpa-onnx/c-api"))
        .define("VC_EXPORT", "__declspec(dllexport)")
        .warnings(true)
        .compile("vc_sherpa_shim");

    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=dylib=sherpa-onnx-c-api");

    // OUT_DIR is target/<profile>/build/<pkg>/out — the exe lives three levels up.
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let target_dir = out_dir
        .ancestors()
        .find(|p| p.file_name().map(|n| n == "target").unwrap_or(false))
        .unwrap_or_else(|| panic!("unexpected OUT_DIR layout: {}", out_dir.display()))
        .to_path_buf();
    let profile = env::var("PROFILE").unwrap_or_else(|_| "release".to_string());
    let profile_dir = target_dir.join(profile);
    fs::create_dir_all(&profile_dir).ok();
    for dll in DLLS {
        let from = lib.join(dll);
        let to = profile_dir.join(dll);
        if !to.exists() || fs::metadata(&from).map(|m| m.len()).unwrap_or(0)
            != fs::metadata(&to).map(|m| m.len()).unwrap_or(u64::MAX)
        {
            if let Err(err) = fs::copy(&from, &to) {
                panic!("cannot copy {} to {}: {err}", from.display(), to.display());
            }
        }
    }
}
