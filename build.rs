use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    let icon = manifest_dir.join("assets").join("icon.ico");
    if icon.exists() {
        #[cfg(target_os = "windows")]
        {
            let mut res = winresource::WindowsResource::new();
            res.set_icon(icon.to_str().unwrap());
            res.set("ProductName", "GitGate");
            res.set("FileDescription", "GitGate —— GitHub 本地隧道代理");
            res.set("CompanyName", "GitGate");
            res.set("LegalCopyright", "MIT License");
            if let Err(e) = res.compile() {
                println!("cargo:warning=嵌入 Windows 图标失败: {e}");
            }
        }
    }
}
