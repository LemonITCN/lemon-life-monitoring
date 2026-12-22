//! LemonLifeMonitoring：极小的服务健康检查程序。

mod app;
mod db;
mod mail;
mod menu;
mod model;
mod net;
mod service;
mod update;
mod util;
mod web;

const HELP: &str = "\
lemon-life-monitoring                    交互菜单
lemon-life-monitoring serve              前台运行（后台服务用的就是它）
lemon-life-monitoring install-service    装成开机自启的服务并启动；已经装过就是更新
lemon-life-monitoring uninstall-service  停止并卸载服务（配置和历史保留）
lemon-life-monitoring version            版本号

环境变量 LEMON_LIFE_DATA 可以指定数据目录。";

fn main() {
    let arg = std::env::args().nth(1);
    let r = match arg.as_deref() {
        None => menu::run(),
        Some("serve") => app::serve(&util::data_dir()),
        Some("install-service") => service::install().map(|_| println!("服务已装好并启动。")),
        Some("uninstall-service") => service::uninstall().map(|_| println!("已卸载服务。")),
        Some("relaunch") => service::wait_and_start(&util::data_dir()),
        Some("version" | "--version" | "-V") => {
            println!("{}", util::VERSION);
            Ok(())
        }
        Some("help" | "--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        Some(x) => Err(format!("没有这个命令：{x}\n\n{HELP}")),
    };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
