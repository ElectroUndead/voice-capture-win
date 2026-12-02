use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const VENDOR: &str = "vendor/sherpa-onnx-win-x64";
const DLLS: [&str; 3] = [
    "sherpa-onnx-c-api.dll",
    "onnxruntime.dll",
    "onnxruntime_providers_shared.dll",
];

fn embed_icon() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("assets/icon.ico");
    resource.set("FileDescription", "VoiceCapture — dictation for Windows");
    resource.set("ProductName", "VoiceCapture");
    resource.set("LegalCopyright", "© 2026 ElectroUndead");
    resource.set("OriginalFilename", "voice-capture-win.exe");
    if let Err(err) = resource.compile() {
        panic!("cannot embed the application icon: {err}");
    }
}

fn main() {
    println!("cargo:rerun-if-changed=native/sherpa_shim.c");
    println!("cargo:rerun-if-changed={VENDOR}/include/sherpa-onnx/c-api/c-api.h");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_icon();
    }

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
