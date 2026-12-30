//! Puts the icon into the exe. Explorer, the taskbar and the window take it from there.
//! Also tells the program which state of the source it is made from, for the error logs of players.

use std::path::Path;
use std::process::Command;

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=app_icon.ico");
    let git = Command::new("git").args(["log", "-1", "--format=%h %cs"]).output();
    let build = git.ok().filter(|o| o.status.success()).and_then(|o| String::from_utf8(o.stdout).ok());
    println!("cargo:rustc-env=HW_BUILD={}", build.as_deref().map_or("unknown", str::trim));
    // It grows with every commit. One that is missing would run this each time.
    let commits = "../../../../.git/logs/HEAD";
    if Path::new(commits).is_file() {
        println!("cargo:rerun-if-changed={commits}");
    }
    winresource::WindowsResource::new().set_icon("app_icon.ico").set("ProductName", "地平线行者 启动器").compile()
}
