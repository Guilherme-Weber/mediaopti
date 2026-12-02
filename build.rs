fn main() {
    // Compile the Slint UI with the Windows 11 Fluent style, always dark.
    // Texts marked @tr("...") are translated from translations/<lang>/LC_MESSAGES/mediaopti.po,
    // bundled into the exe; one entry per text (no per-component context).
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into())
        .with_bundled_translations("translations")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("failed to compile the UI");
    println!("cargo:rerun-if-changed=translations");

    // Embed the app icon into mediaopti.exe (shown in Explorer and the taskbar).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.compile().expect("failed to embed the Windows icon");
    }
    println!("cargo:rerun-if-changed=assets/icon.ico");
}
