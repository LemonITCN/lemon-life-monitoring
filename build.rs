//! 把 web/ 下的页面压成 gzip 编进程序。
use std::io::Write;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=web");
    println!("cargo:rerun-if-env-changed=LIFE_BUILD_VERSION");
    let out = std::env::var("OUT_DIR").unwrap();
    for f in ["index.html", "style.css", "app.js", "icon.svg"] {
        let data = std::fs::read(Path::new("web").join(f)).unwrap();
        let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(&data).unwrap();
        std::fs::write(Path::new(&out).join(format!("{f}.gz")), z.finish().unwrap()).unwrap();
    }
}
