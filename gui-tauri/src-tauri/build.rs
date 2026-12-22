use std::path::Path;

fn main() {
    // 保证仅跑 cargo clippy/test（尚未执行 pnpm build）时 frontendDist 目录存在，不阻断工作区编译
    let dist_dir = Path::new("../dist");
    if !dist_dir.exists() {
        let _ = std::fs::create_dir_all(dist_dir);
    }
    tauri_build::build()
}
