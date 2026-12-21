//! Steam 遊戲庫：這台裝了哪些 Steam 遊戲、裝在哪裡、遊戲資料夾裡有哪些程式。
//! 有些遊戲從 Steam 開會「沒反應」（錯誤視窗沒跳出來），手動開 exe 才看到 0xc000007b；
//! 這裡讓人用遊戲名稱選，不用自己找 exe。只讀 Steam 的設定檔，不改任何東西。
//! 讀的檔案（文字格式，在這台 Steam 上看過實際內容）：
//!   登錄檔 HKCU\Software\Valve\Steam 的 SteamPath（Steam 裝在哪）
//!   <Steam>\steamapps\libraryfolders.vdf（每個遊戲庫資料夾的 "path"）
//!   <遊戲庫>\steamapps\appmanifest_<編號>.acf（"appid"、"name"、"installdir"）；遊戲在 <遊戲庫>\steamapps\common\<installdir>
//!   （Steam 官方說明：遊戲裝在遊戲庫的 steamapps\common 底下 https://help.steampowered.com/en/faqs/view/4BD4-4528-6B2E-8327）

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ};

use crate::w;

#[derive(Debug, Clone)]
pub struct SteamGame {
    pub appid: String,
    pub name: String,
    pub dir: PathBuf,
}

/// Steam 文字設定檔（VDF）裡所有用引號包起來的字；大括號不用管，鍵和值都是一個接一個的字
fn tokens(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '"' {
            continue;
        }
        let mut t = String::new();
        while let Some(c) = it.next() {
            match c {
                '\\' => {
                    if let Some(n) = it.next() {
                        t.push(match n {
                            'n' => '\n',
                            't' => '\t',
                            x => x,
                        });
                    }
                }
                '"' => break,
                x => t.push(x),
            }
        }
        out.push(t);
    }
    out
}

fn value<'a>(t: &'a [String], key: &str) -> Option<&'a str> {
    t.iter().position(|x| x.eq_ignore_ascii_case(key)).and_then(|i| t.get(i + 1)).map(String::as_str)
}

/// 正在執行的這個 Windows 上，Steam 裝在哪（登錄檔）
pub fn steam_root() -> Option<PathBuf> {
    let mut k: HKEY = null_mut();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, w(r"Software\Valve\Steam").as_ptr(), 0, KEY_READ, &mut k) } != 0 {
        return None;
    }
    let mut buf = [0u16; 520];
    let (mut len, mut ty) = ((buf.len() * 2) as u32, 0u32);
    let r = unsafe { RegQueryValueExW(k, w("SteamPath").as_ptr(), null(), &mut ty, buf.as_mut_ptr().cast(), &mut len) };
    unsafe { RegCloseKey(k) };
    if r != 0 {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..(len as usize / 2).min(buf.len())]);
    let p = PathBuf::from(s.trim_end_matches('\0').replace('/', r"\"));
    p.is_dir().then_some(p)
}

/// 這台裝的 Steam 遊戲（照名稱排）；沒裝 Steam、在 PE 裡就是空的
pub fn steam_games() -> Vec<SteamGame> {
    steam_root().map(|r| steam_games_in(&r)).unwrap_or_default()
}

/// 從 Steam 安裝資料夾找全部遊戲庫和遊戲
pub fn steam_games_in(root: &Path) -> Vec<SteamGame> {
    let mut libs = vec![root.to_path_buf()];
    if let Ok(s) = fs::read_to_string(root.join("steamapps").join("libraryfolders.vdf")) {
        let t = tokens(&s);
        for (i, k) in t.iter().enumerate() {
            let v = t.get(i + 1).map(String::as_str).unwrap_or("");
            // 新格式是 "path" "D:\\SteamLibrary"；舊格式（2021 年以前）直接是 "1" "D:\\SteamLibrary"
            let old = !k.is_empty() && k.chars().all(|c| c.is_ascii_digit()) && v.contains(":\\");
            if k.eq_ignore_ascii_case("path") || old {
                libs.push(PathBuf::from(v));
            }
        }
    }
    let mut seen_lib = HashSet::new();
    let mut seen_app = HashSet::new();
    let mut games = vec![];
    for lib in libs {
        if !seen_lib.insert(lib.to_string_lossy().to_lowercase()) {
            continue;
        }
        let apps = lib.join("steamapps");
        let Ok(rd) = fs::read_dir(&apps) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if !(n.starts_with("appmanifest_") && n.ends_with(".acf")) {
                continue;
            }
            let Ok(s) = fs::read_to_string(e.path()) else { continue };
            let t = tokens(&s);
            let (Some(id), Some(name), Some(dir)) = (value(&t, "appid"), value(&t, "name"), value(&t, "installdir")) else { continue };
            let dir = apps.join("common").join(dir);
            // 228980＝Steamworks Common Redistributables（Steam 自己的執行庫安裝包，不是遊戲；這台的 appmanifest 看過）
            if id != "228980" && dir.is_dir() && seen_app.insert(id.to_string()) {
                games.push(SteamGame { appid: id.into(), name: name.into(), dir });
            }
        }
    }
    games.sort_by_key(|g| g.name.to_lowercase());
    games
}

/// 用名稱或編號找遊戲：編號完全相同、名稱完全相同（不分大小寫）優先，再來是名稱含這幾個字的
pub fn find_game<'a>(games: &'a [SteamGame], q: &str) -> Vec<&'a SteamGame> {
    let q = q.trim().to_lowercase();
    let exact: Vec<_> = games.iter().filter(|g| g.appid == q || g.name.to_lowercase() == q).collect();
    if !exact.is_empty() {
        return exact;
    }
    games.iter().filter(|g| !q.is_empty() && g.name.to_lowercase().contains(&q)).collect()
}

// 只略過列出來的資料夾名稱（暴雪這類遊戲的本體放在 _retail_，不能整個底線開頭都略過）
const SKIP_DIRS: [&str; 11] = ["_commonredist", "commonredist", "redist", "redistributables", "directx", "vcredist", "dotnet", "installer", "installers", "prereqs", "prerequisites"];
const SKIP_EXE: [&str; 12] = ["unins", "crashhandler", "crashreport", "crashpad", "crashsender", "crashdump", "redist", "dxsetup", "dotnet", "prereq", "uninstall", "setup"];
const MAX_PROGRAMS: usize = 30;

/// 找剛好一個遊戲；找不到、好幾個符合、這台沒有 Steam 都回給人看的一句話（視窗、命令列、MCP 共用）
pub fn find_one(games: &[SteamGame], q: &str) -> Result<SteamGame, String> {
    if games.is_empty() {
        return Err(crate::L!("這台找不到 Steam 的遊戲庫（未安裝 Steam，或在 WinPE 裡）", "No Steam library found on this PC (Steam isn't installed, or this is WinPE)"));
    }
    match find_game(games, q).as_slice() {
        [g] => Ok((*g).clone()),
        [] => Err(crate::L!("這台的 Steam 遊戲裡找不到「{}」；可以先列出清單（命令列 --list-steam，或 MCP 的 list_steam_games）",
                            "No installed Steam game matches \"{}\"; list them first (--list-steam on the command line, or list_steam_games over MCP)", q)),
        many => {
            let names: Vec<String> = many.iter().map(|g| format!("{}（{}）", g.name, g.appid)).collect();
            Err(crate::L!("有好幾個遊戲符合「{}」：{}；請說得更完整，或用括號裡的 appid", "Several games match \"{}\": {}; be more specific or use the appid in brackets", q, names.join("、")))
        }
    }
}

/// 遊戲資料夾裡要查的程式（大的排前面：遊戲本體通常最大；最多 30 支）。
/// ponytail: 不讀 Steam 的啟動設定（appinfo.vdf 是二進位格式），把遊戲資料夾往下六層的程式都查（Conqueror's Blade 的本體在第 4 層）；
/// 略過可轉散發套件的資料夾（_CommonRedist 這類）和解除安裝、當機回報、安裝程式。要準確知道 Steam 開哪支再解析 appinfo.vdf
pub fn game_programs(dir: &Path) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<(u64, usize, PathBuf)>) {
        let Ok(rd) = fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if depth < 6 && !n.starts_with('.') && !SKIP_DIRS.contains(&n.as_str()) {
                    walk(&e.path(), depth + 1, out);
                }
            } else if n.ends_with(".exe") && !SKIP_EXE.iter().any(|s| n.contains(s)) {
                out.push((e.metadata().map_or(0, |m| m.len()), depth, e.path()));
            }
        }
    }
    let mut v = vec![];
    walk(dir, 0, &mut v);
    v.sort_by_key(|(size, d, p)| (std::cmp::Reverse(*size), *d, p.to_string_lossy().to_lowercase()));
    v.into_iter().take(MAX_PROGRAMS).map(|(_, _, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_libraries_and_games() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("target").join("test-tmp").join(format!("steam_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let root = d.join("Steam");
        let lib2 = d.join("SteamLibrary");
        fs::create_dir_all(root.join("steamapps").join("common").join("GameA")).unwrap();
        fs::create_dir_all(lib2.join("steamapps").join("common").join("Game B").join("bin").join("x64")).unwrap();
        fs::create_dir_all(lib2.join("steamapps").join("common").join("Game B").join("_CommonRedist")).unwrap();
        let esc = |p: &Path| p.display().to_string().replace('\\', r"\\");
        fs::write(root.join("steamapps").join("libraryfolders.vdf"),
                  format!("\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n", esc(&root), esc(&lib2))).unwrap();
        fs::write(root.join("steamapps").join("appmanifest_10.acf"), "\"AppState\"\n{\n\t\"appid\"\t\t\"10\"\n\t\"name\"\t\t\"Game A\"\n\t\"installdir\"\t\t\"GameA\"\n}\n").unwrap();
        fs::write(lib2.join("steamapps").join("appmanifest_20.acf"), "\"AppState\"\n{\n\t\"appid\"\t\t\"20\"\n\t\"name\"\t\t\"活俠傳 \\\"B\\\"\"\n\t\"installdir\"\t\t\"Game B\"\n}\n").unwrap();
        fs::write(lib2.join("steamapps").join("appmanifest_30.acf"), "\"AppState\"\n{\n\t\"appid\"\t\t\"30\"\n\t\"name\"\t\t\"沒裝好\"\n\t\"installdir\"\t\t\"Gone\"\n}\n").unwrap();
        let games = steam_games_in(&root);
        let names: Vec<&str> = games.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Game A", "活俠傳 \"B\""], "資料夾不在的不列");
        assert_eq!(find_game(&games, "20")[0].name, "活俠傳 \"B\"");
        assert_eq!(find_game(&games, "game a").len(), 1);
        assert_eq!(find_game(&games, "活俠").len(), 1);
        assert!(find_game(&games, "zzz").is_empty());
        let b = &games[1].dir;
        for f in ["game.exe", "unins000.exe", "UnityCrashHandler64.exe"] {
            fs::write(b.join(f), b"MZ").unwrap();
        }
        fs::write(b.join("bin").join("x64").join("game-x64.exe"), [b'M'; 100]).unwrap();
        fs::write(b.join("_CommonRedist").join("vc_redist.x64.exe"), b"MZ").unwrap();
        fs::create_dir_all(b.join("_retail_")).unwrap();
        fs::write(b.join("_retail_").join("crashtest.exe"), [b'M'; 50]).unwrap(); // 名字含 crash 的正常程式、底線資料夾都要查
        let deep = b.join("game").join("x64").join("Ship").join("client");
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("client.exe"), b"MZ").unwrap();
        let progs: Vec<String> = game_programs(b).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(progs, ["game-x64.exe", "crashtest.exe", "game.exe", "client.exe"], "大的排前面、第 4 層和 _retail_ 也找得到、略過解除安裝、當機回報、可轉散發套件");
        assert!(find_one(&games, "活").is_ok() && find_one(&games, "zzz").is_err() && find_one(&[], "x").is_err());
        let _ = fs::remove_dir_all(&d);
    }
}
