// 编译 ui/*.slint。新增 .slint 文件必须在这里登记，否则不会触发重编译。
fn main() {
    println!("cargo:rerun-if-changed=ui");
    slint_build::compile_with_config(
        "ui/main.slint",
        slint_build::CompilerConfiguration::new().with_style("fluent".into()),
    )
    .expect("Slint 界面编译失败");
}
