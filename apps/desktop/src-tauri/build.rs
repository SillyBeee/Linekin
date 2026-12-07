fn main() {
    tauri_build::build();
    println!("cargo:rerun-if-env-changed=LINEKIN_SUPPLIER_HELPER_SHA256");
    let hash = std::env::var("LINEKIN_SUPPLIER_HELPER_SHA256").unwrap_or_default();
    let valid = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    let generated = if valid {
        format!("pub const EMBEDDED_SUPPLIER_HELPER_SHA256: Option<&str> = Some(\"{hash}\");\n")
    } else {
        "pub const EMBEDDED_SUPPLIER_HELPER_SHA256: Option<&str> = None;\n".to_owned()
    };
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"))
        .join("supplier_helper_integrity.rs");
    std::fs::write(out, generated).expect("write helper integrity metadata");
}
