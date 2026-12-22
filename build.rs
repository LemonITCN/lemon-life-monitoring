//! 把 web/ 下的页面压成 gzip 编进程序。
use std::io::Write;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=web");
    println!("cargo:rerun-if-env-changed=LIFE_BUILD_VERSION");
    println!("cargo:rustc-env=LIFE_PLATFORM={}", platform(&std::env::var("TARGET").unwrap()));
    let out = std::env::var("OUT_DIR").unwrap();
    for f in ["index.html", "style.css", "app.js", "icon.svg"] {
        let data = std::fs::read(Path::new("web").join(f)).unwrap();
        let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(&data).unwrap();
        std::fs::write(Path::new(&out).join(format!("{f}.gz")), z.finish().unwrap()).unwrap();
    }
}

/// 安装包文件名里的平台名，与 .github/workflows/release.yml 一致
fn platform(target: &str) -> String {
    let os = ["linux", "windows", "darwin"].into_iter().find(|o| target.contains(o)).unwrap_or("other").replace("darwin", "macos");
    let arch = match target.split('-').next().unwrap() {
        "aarch64" => "arm64",
        "i686" => "x86",
        "armv7" => "armv7",
        "arm" => "armv6",
        "riscv64gc" => "riscv64",
        a => a,
    };
    format!("{os}-{arch}")
}
