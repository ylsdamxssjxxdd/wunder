fn main() {
    for path in [
        "ui/probe.slint",
        "ui/timeline_observed.slint",
        "ui/theme.slint",
        "ui/i18n.slint",
        "ui/markdown-rich.slint",
        "ui/patch_diff_card.slint",
        "ui/workflow_detail.slint",
        "ui/tool_icons.slint",
        "ui/status_icon.slint",
        "ui/tool_process.slint",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    std::env::set_var("SLINT_ENABLE_EXPERIMENTAL_FEATURES", "closures");
    slint_build::compile_with_config(
        "ui/probe.slint",
        slint_build::CompilerConfiguration::new()
            .with_style("fluent".into())
            .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles),
    )
    .expect("compile probe UI");
}
