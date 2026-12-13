// 把图标嵌进 Windows 的 exe 文件，资源管理器、开始菜单、任务栏都会显示它。
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/diffy.ico");
        res.compile().expect("failed to embed icon");
    }
}
