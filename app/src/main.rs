//! 對號 Dll-match：程式打不開（0xc000007b、「找不到 xxx.dll」）時，選那支程式，查它要的 DLL 哪個找不到、哪個 32／64 位元對不上。
//! 只讀檔案，不執行那支程式、不改任何東西。視窗查完不自動存檔，按「儲存結果…」才存；命令列的結果存在本工具旁的 dll-match-results（文字檔＋JSON）。
//! 畫面照 Windows 介面語言用中文或英文，選單「語言」或命令列 --lang en|zh 可以換。
//! 命令列：dll-match.exe --check <程式> [--windows <磁碟或 Windows 資料夾>] [--out <資料夾>]   不開視窗，印一行 JSON
//!         dll-match.exe --mcp   當 MCP 伺服器（stdio），給 Claude Code、Codex、Claude Desktop 這類 AI agent 呼叫
//!         dll-match.exe --list-steam、--check-steam <遊戲名稱或 appid>   查 Steam 遊戲（印一行 JSON）
#![windows_subsystem = "windows"]

use std::path::{Path, PathBuf};

use dll_match_core::{self as dll, gui, steam, Report, L};
use serde_json::json;
use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};

const VER: &str = env!("CARGO_PKG_VERSION");
const URL: &str = "https://github.com/nec789tw/dll-match";

fn usage() -> String {
    L!("對號 Dll-match：程式打不開時，查它要的 DLL 哪個找不到、哪個 32／64 位元對不上
用法：
  dll-match.exe                     開視窗，選程式或把程式拖進視窗
  dll-match.exe <程式>              開視窗並直接檢查那支
  dll-match.exe --check <程式> [--windows <磁碟或 Windows 資料夾>] [--out <資料夾>]
                                    不開視窗，印一行 JSON；結果存 <資料夾>（預設本工具旁的 dll-match-results）
  dll-match.exe --mcp               當 MCP 伺服器（stdio），給 AI agent 呼叫
  dll-match.exe --list-steam        列出這台的 Steam 遊戲（印一行 JSON）
  dll-match.exe --check-steam <遊戲名稱或 appid> [--out <資料夾>]
                                    查那個 Steam 遊戲資料夾裡的全部程式，每支存一份，印一行 JSON
  --lang en|zh                      指定語言（預設照 Windows 介面語言）
結束碼：0 沒找到問題、1 有問題、2 未完成（無法檢查、無法存檔、看不到程式需要哪些 DLL）
這是視窗程式：在 cmd 要拿結束碼用 start /wait dll-match.exe --check …；PowerShell 用 Start-Process -Wait -PassThru",
       "對號 Dll-match: find which DLL is missing or 32/64-bit mismatched when a program won't start
Usage:
  dll-match.exe                     open the window; choose a program or drop it on the window
  dll-match.exe <program>           open the window and check that program
  dll-match.exe --check <program> [--windows <drive or Windows folder>] [--out <folder>]
                                    no window; print one line of JSON; save results to <folder> (default: dll-match-results next to this tool)
  dll-match.exe --mcp               run as an MCP server (stdio) for AI agents
  dll-match.exe --list-steam        list the Steam games on this PC (one line of JSON)
  dll-match.exe --check-steam <game name or appid> [--out <folder>]
                                    check every program in that Steam game's folder, save one report each, print one line of JSON
  --lang en|zh                      choose the language (default: the Windows display language)
Exit codes: 0 no problems found, 1 problems found, 2 not completed (couldn't check, couldn't save, or the program's DLLs aren't visible)
This is a GUI program: in cmd use start /wait dll-match.exe --check … to get the exit code; in PowerShell use Start-Process -Wait -PassThru")
}

fn about() -> String {
    L!("對號 Dll-match v{0}
程式打不開時，查它要的 DLL 哪個找不到、哪個 32／64 位元對不上。只讀檔案，不執行那支程式、不改任何東西。

{2}

原始碼：{1}
程式碼採 MIT 授權。「元新電腦」「Yuanxintec」「對號 Dll-match」名稱、鷹形 LOGO、程式圖示與視窗橫幅不在 MIT 授權範圍內（見 TRADEMARKS.md）。
用到的第三方元件與授權見 THIRD-PARTY-NOTICES.txt。

本工具與 Microsoft 無關，也沒有經過 Microsoft 認可。Windows、Visual C++、DirectX 是 Microsoft 的商標。",
       "對號 Dll-match v{0}
Finds which DLL is missing or 32/64-bit mismatched when a program won't start. Read-only: the program is not run and nothing is changed.

{2}

Source code: {1}
The code is licensed under the MIT License. The names \"元新電腦\", \"Yuanxintec\" and \"對號 Dll-match\", the eagle logo, the program icon and the window banner are not covered by the MIT License (see TRADEMARKS.md).
Third-party components and their licenses: see THIRD-PARTY-NOTICES.txt.

This tool is not affiliated with or endorsed by Microsoft. Windows, Visual C++ and DirectX are trademarks of Microsoft.", VER, URL, gui::shop_info())
}

fn tool_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

fn out_dir(out: Option<&str>) -> PathBuf {
    let b = out.map(PathBuf::from).unwrap_or_else(|| tool_dir().join("dll-match-results"));
    std::path::absolute(&b).unwrap_or(b)
}

/// 檢查一支、存檔：(報告, 存到哪個文字檔 或 沒存的原因)
fn inspect(exe: &Path, windows: Option<&str>) -> Result<Report, String> {
    if !exe.is_file() {
        return Err(L!("找不到檔案：{}", "File not found: {}", exe.display()));
    }
    let (win, live) = dll::pick_windows(exe, windows)?;
    Ok(dll::check(exe, &dll::Ctx::new(&win, live)))
}

/// 命令列用：查完存檔
fn run(exe: &Path, windows: Option<&str>, out: &Path) -> Result<(Report, Result<PathBuf, String>), String> {
    let rep = inspect(exe, windows)?;
    let saved = dll::save(&rep, out);
    Ok((rep, saved))
}

fn cli(prog: &str, windows: Option<&str>, out: Option<&str>) -> i32 {
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }; // 在 cmd 裡直接跑也看得到輸出
    let (v, code) = match run(Path::new(prog), windows, &out_dir(out)) {
        Ok((rep, saved)) => {
            let mut v = json!({
                "status": "ok", "program": prog, "windows": rep.win.display().to_string(),
                "problem_count": rep.problems.len(), "problems": rep.problems.iter().map(|(_, t)| t).collect::<Vec<_>>(),
                "minor_count": rep.minor.len(), "imports_empty": rep.imports_empty(),
            });
            let code = match saved {
                Ok(t) => {
                    v["txt"] = json!(t.display().to_string());
                    v["json"] = json!(t.with_extension("json").display().to_string());
                    if !rep.problems.is_empty() { 1 } else if rep.imports_empty() { 2 } else { 0 } // 看不到要哪些 DLL＝沒做完，不是沒問題
                }
                Err(e) => {
                    v["save_error"] = json!(e);
                    2
                }
            };
            (v, code)
        }
        Err(e) => (json!({ "status": "error", "program": prog, "error": e }), 2),
    };
    println!("{v}");
    code
}


/// 命令列 --list-steam：這台的 Steam 遊戲，印一行 JSON；沒有 Steam 結束碼 2
fn cli_list_steam() -> i32 {
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    let games = steam::steam_games();
    let list: Vec<_> = games.iter().map(|g| json!({ "appid": g.appid, "name": g.name, "folder": g.dir.display().to_string() })).collect();
    println!("{}", json!({ "count": games.len(), "games": list }));
    if games.is_empty() { 2 } else { 0 }
}

/// 命令列 --check-steam：查那個遊戲資料夾裡的全部程式、每支存一份，印一行 JSON。結束碼 0 都沒問題、1 有問題、2 沒做完
fn cli_check_steam(q: &str, out: Option<&str>) -> i32 {
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    let g = match steam::find_one(&steam::steam_games(), q) {
        Ok(g) => g,
        Err(e) => {
            println!("{}", json!({ "status": "error", "game": q, "error": e }));
            return 2;
        }
    };
    let game = json!({ "appid": g.appid, "name": g.name, "folder": g.dir.display().to_string() });
    let exes = steam::game_programs(&g.dir);
    if exes.is_empty() {
        println!("{}", json!({ "status": "error", "game": game, "error": L!("遊戲資料夾裡找不到程式", "No programs found in the game folder") }));
        return 2;
    }
    let out = out_dir(out);
    let (mut programs, mut bad, mut incomplete) = (vec![], 0, false);
    for exe in &exes {
        let prog = exe.display().to_string();
        match run(exe, None, &out) {
            Ok((rep, saved)) => {
                let mut v = json!({ "program": prog, "problem_count": rep.problems.len(), "problems": rep.problems.iter().map(|(_, t)| t).collect::<Vec<_>>(),
                                    "imports_empty": rep.imports_empty() });
                match saved {
                    Ok(t) => v["txt"] = json!(t.display().to_string()),
                    Err(e) => {
                        v["save_error"] = json!(e);
                        incomplete = true;
                    }
                }
                bad += usize::from(!rep.problems.is_empty());
                programs.push(v);
            }
            Err(e) => {
                incomplete = true;
                programs.push(json!({ "program": prog, "error": e }));
            }
        }
    }
    println!("{}", json!({ "status": "ok", "game": game, "programs_checked": exes.len(), "programs_with_problems": bad, "programs": programs }));
    if bad > 0 { 1 } else if incomplete { 2 } else { 0 }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut check, mut windows, mut out, mut file, mut lang) = (None, None, None, None, None);
    let (mut check_steam, mut list_steam) = (None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--check" => check = it.next().cloned(),
            "--windows" => windows = it.next().cloned(),
            "--out" => out = it.next().cloned(),
            "--lang" => lang = it.next().cloned(),
            "--check-steam" => check_steam = it.next().cloned(),
            "--list-steam" => list_steam = true,
            "--mcp" | "--help" | "-h" | "/?" => {}
            x if !x.starts_with("--") && file.is_none() => file = Some(x.to_string()),
            _ => {}
        }
    }
    dll::set_english(match lang.as_deref().map(str::to_lowercase).as_deref() {
        Some("en") => true,
        Some("zh") => false,
        _ => !dll::windows_is_chinese(),
    });
    if args.iter().any(|a| a == "--mcp") {
        // 標準輸入輸出就是 MCP 的通道：不接主控台、不印別的東西
        std::process::exit(dll::mcp::serve());
    }
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h" | "/?")) {
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
        println!("{}", usage());
        return;
    }
    // 「D:」補成「D:\」、轉完整路徑：要在選檔對話框改掉目前資料夾之前做
    let windows = windows.map(|s| dll::fix_drive(&s));
    if list_steam {
        std::process::exit(cli_list_steam());
    }
    if let Some(q) = check_steam {
        std::process::exit(cli_check_steam(&q, out.as_deref()));
    }
    if let Some(p) = check {
        std::process::exit(cli(&p, windows.as_deref(), out.as_deref()));
    }
    // 視窗查完不自動存檔（使用者說要存才存）；按「儲存結果…」才存到他選的地方
    let (win2, win3) = (windows.clone(), windows.clone());
    gui::run(gui::Gui {
        title: L!("對號 Dll-match v{}｜程式打不開時查缺哪個 DLL", "對號 Dll-match v{} | Why won't this program start?", VER),
        out_line: L!("檢查完不會自動存檔；需要保留請按「儲存結果…」（Ctrl+S）", "Results aren't saved automatically. To keep them, click \"Save results…\" (Ctrl+S)."),
        check: Box::new(move |exe| {
            let rep = inspect(exe, win2.as_deref())?;
            Ok((rep, L!("未存檔；需要保留請按「儲存結果…」（Ctrl+S）", "Not saved. To keep it, click \"Save results…\" (Ctrl+S)."), false))
        }),
        open_dir: Box::new(|| None),
        save_as: true,
        ai_connect: true,
        about: Some(about()),
        // 換語言：開一個另一種語言的新視窗（同樣對照的 Windows）；開不成就回 false，舊視窗不關
        relaunch: Some(Box::new(move || {
            let Ok(me) = std::env::current_exe() else { return false };
            let mut c = std::process::Command::new(me);
            c.args(["--lang", if dll::is_zh() { "en" } else { "zh" }]);
            if let Some(w) = &win3 {
                c.args(["--windows", w]);
            }
            c.spawn().is_ok()
        })),
        ready: None,
        file: file.map(PathBuf::from),
    });
}
