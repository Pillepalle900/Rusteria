//! Embeds the icon and the manifest (modern controls, sharp scaling) and puts the WebView2 loader next to the exe.
use std::{env, fs, path::Path, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=app.ico");
    println!("cargo:rerun-if-changed=WebView2Loader.dll");
    let (out, profile) = (env::var("OUT_DIR").unwrap(), env::var("PROFILE").unwrap());
    let dir = Path::new(&out).ancestors().find(|p| p.ends_with(&profile)).expect("output folder not found");
    fs::copy("WebView2Loader.dll", dir.join("WebView2Loader.dll")).unwrap();

    // Without our own manifest inside the exe, MinGW's default one wins.
    let (rc, obj) = (Path::new(&out).join("app.rc"), Path::new(&out).join("app.o"));
    fs::copy("app.manifest", Path::new(&out).join("app.manifest")).unwrap();
    fs::copy("app.ico", Path::new(&out).join("app.ico")).unwrap();
    fs::write(&rc, "1 24 \"app.manifest\"\n1 ICON \"app.ico\"\n").unwrap();
    let ok = Command::new("windres").current_dir(&out).args(["app.rc", "app.o"]).status();
    assert!(ok.is_ok_and(|s| s.success()), "windres failed, please build with build.ps1");
    println!("cargo:rustc-link-arg-bins={}", obj.display());
}
