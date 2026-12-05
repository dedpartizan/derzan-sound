use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=derzan_sound.ico");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let res_obj = out_dir.join("app_res.o");

    let windres = if PathBuf::from(r"C:\mingw64\bin\windres.exe").exists() {
        r"C:\mingw64\bin\windres.exe"
    } else {
        "windres"
    };

    let status = Command::new(windres)
        .args(["app.rc", "-O", "coff", "-o"])
        .arg(&res_obj)
        .status()
        .expect("Не удалось запустить windres.exe для упаковки иконки");
    assert!(status.success(), "windres.exe завершился с ошибкой");

    println!("cargo:rustc-link-arg-bins={}", res_obj.display());
}
