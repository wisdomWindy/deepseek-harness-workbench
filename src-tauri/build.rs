use sha2::{Digest, Sha256};

fn main() {
    println!("cargo:rerun-if-env-changed=WORKBENCH_UPDATE_ENDPOINT");
    println!("cargo:rerun-if-env-changed=WORKBENCH_UPDATE_PUBKEY");
    println!("cargo:rerun-if-changed=runtime-dist/inventory.json");
    let hash = std::fs::read("runtime-dist/inventory.json")
        .map(|bytes| format!("{:x}", Sha256::digest(bytes)))
        .unwrap_or_default();
    println!("cargo:rustc-env=WORKBENCH_RUNTIME_MANIFEST_SHA={hash}");
    tauri_build::build();
}
