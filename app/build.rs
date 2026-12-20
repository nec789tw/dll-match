// 把 exe 圖示與視窗橫幅包進 exe。圖檔是元新電腦的品牌，不在 MIT 授權範圍內（見 TRADEMARKS.md）
fn main() {
    println!("cargo:rerun-if-changed=assets");
    embed_resource::compile("assets/resource.rc", embed_resource::NONE).manifest_optional().unwrap();
}
