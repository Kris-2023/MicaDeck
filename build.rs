use std::{env, path::PathBuf, process::Command};

fn main() {
    for file in ["app.rc", "app.manifest", "assets/kris.ico"] {
        println!("cargo:rerun-if-changed={file}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let resource = out.join(if msvc { "kris.res" } else { "kris.o" });
    let status = if msvc {
        Command::new("rc.exe")
            .args(["/nologo", "/fo"])
            .arg(&resource)
            .arg("app.rc")
            .status()
            .expect("Use a Visual Studio Developer PowerShell with the Windows SDK (rc.exe)")
    } else {
        Command::new("windres")
            .args(["-i", "app.rc", "-O", "coff", "-o"])
            .arg(&resource)
            .status()
            .expect("Add MinGW-w64 windres to PATH")
    };
    assert!(status.success(), "Failed to compile app.rc");
    println!("cargo:rustc-link-arg={}", resource.display());
}
