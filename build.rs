// иконка и название: ресурсы уже скомпилированы из assets/app.rc, остаётся прилинковать
fn main() {
    let var = |name| std::env::var(name).unwrap_or_default();
    println!("cargo:rerun-if-changed=assets");
    if var("CARGO_CFG_TARGET_OS") == "windows" {
        let file = if var("CARGO_CFG_TARGET_ENV") == "msvc" { "app.res" } else { "app.o" };
        println!("cargo:rustc-link-arg-bins={}/assets/{file}", var("CARGO_MANIFEST_DIR"));
    }
}
