fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let profile = out
            .ancestors()
            .find(|p| p.file_name() == Some("build".as_ref()))
            .unwrap()
            .parent()
            .unwrap();
        let manifest = profile.join("naui-winappsdk/naui-winappsdk.manifest");
        println!("cargo:rustc-link-arg-bin=PortstackDesktop=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=PortstackDesktop=/MANIFESTINPUT:{}",
            manifest.display()
        );
    }
}
