fn emit_pinned_hash(primary: &str, fallback: &str) {
    println!("cargo:rerun-if-env-changed={primary}");
    println!("cargo:rerun-if-env-changed={fallback}");
    let raw = std::env::var(primary)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var(fallback)
                .ok()
                .filter(|s| !s.trim().is_empty())
        });
    if let Some(raw) = raw {
        let t = raw.trim();
        if t.len() != 64 || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
            panic!("{primary} must be empty or exactly 64 hex characters");
        }
        println!("cargo:rustc-env={primary}={}", t.to_ascii_lowercase());
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    emit_pinned_hash("VESPERA_LOCK_SVC_SHA256", "LITEWALL_LOCK_SVC_SHA256");
    emit_pinned_hash("VESPERA_LOCK_TAP_SHA256", "LITEWALL_LOCK_TAP_SHA256");
}
