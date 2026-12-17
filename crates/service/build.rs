//! The engine DLL manifest the portable service checks before loading anything (`portable.rs`): the SHA-256 of each
//! DLL in `FOXY_ENGINES_DIR` (default `desktop/engines/out`) at build time. A DLL that isn't there is left out, and the
//! portable service then refuses it.

use std::{env, fs, path::PathBuf};

use sha2::{Digest, Sha256};

/// System DLLs we import whose own imports aren't all KnownDLLs (found by planting; see the link args below).
const DELAY_LOAD: [&str; 1] = ["rasapi32.dll"];

const DLLS: [&str; 3] = ["foxy-engine.dll", "libcronet.dll", "wintun.dll"];

fn main() {
    println!("cargo:rerun-if-env-changed=FOXY_ENGINES_DIR");
    let dir = env::var_os("FOXY_ENGINES_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../engines/out"));
    let mut out = String::from("&[");
    for name in DLLS {
        let p = dir.join(name);
        println!("cargo:rerun-if-changed={}", p.display());
        if let Ok(bytes) = fs::read(&p) {
            let hex: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
            out.push_str(&format!("({name:?}, {hex:?}),"));
        }
    }
    out.push(']');
    fs::write(PathBuf::from(env::var("OUT_DIR").unwrap()).join("engine_manifest.rs"), out).unwrap();
    // The elevated portable service runs from a folder others may write: its own static imports (System32 DLLs that
    // aren't KnownDLLs) must never resolve from there. 0x800 = LOAD_LIBRARY_SEARCH_SYSTEM32.
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        // The flag covers only our direct imports: rasapi32's own import rasman.dll still resolved from our folder
        // (tested by planting). Delay-loaded, rasapi32 loads on first use, after `portable::harden_dll_search`.
        for dll in DELAY_LOAD {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
