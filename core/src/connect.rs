//! 一鍵把對號接到 AI 程式（Claude Desktop、Claude Code、Codex）當 MCP 伺服器：偵測有沒有裝、接上、拿掉。
//! 只動各家設定裡名稱叫 dll-match 的那一項。第一次改設定檔之前，在同一個資料夾留一份原樣（<檔名>.dll-match.bak，之後不覆蓋，
//! 所以永遠救得回對號碰過之前的樣子）。設定檔讀不懂（不是 UTF-8、JSON 壞掉、有認不出的 dll-match 寫法）就一律不動。
//! 寫法依據：
//! - Claude Desktop：MCP 官方文件（modelcontextprotocol.io/docs/develop/connect-local-servers）寫
//!   %APPDATA%\Claude\claude_desktop_config.json 的 mcpServers，改完要完全結束再開。
//!   商店版（MSIX）的設定檔不在那裡，實際在 %LOCALAPPDATA%\Claude-Data\claude_<id>\（店主電腦實測，官方沒寫）；
//!   這時 %APPDATA%\Claude 只剩一個記號檔 .user-data-left.claude_<id>，用它挑對的子資料夾。
//!   Claude Desktop 開著時會一直寫這個檔，可能把我們加的蓋回去，所以開著就不讓接，請使用者先完全結束它。
//! - Claude Code：官方文件（code.claude.com/docs/en/mcp）用 claude mcp add --scope user 名稱 -- 指令；
//!   同名再加會失敗，所以先 remove 再 add。user scope 存在 ~/.claude.json 最外層的 mcpServers（文件只寫檔名，結構是實測）。
//!   這個檔由 claude 自己的指令改，對號不直接寫，也不另外備份。
//! - Codex：OpenAI 官方 MCP 文件（developers.openai.com/codex/mcp）：~/.codex/config.toml 的 [mcp_servers.名稱]。

use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// 在各家設定裡的名字
pub const NAME: &str = "dll-match";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum App {
    ClaudeDesktop,
    ClaudeCode,
    Codex,
}

pub const APPS: [App; 3] = [App::ClaudeDesktop, App::ClaudeCode, App::Codex];

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    /// 這台沒有裝
    Missing,
    /// 有裝、還沒接
    Off,
    /// 接的就是這一支對號
    On,
    /// 接的是別的位置的對號（搬過家）
    Elsewhere(String),
    /// 設定檔讀不懂（編碼、格式），不會去改它
    Unreadable,
}

impl App {
    pub fn title(self) -> &'static str {
        match self {
            App::ClaudeDesktop => "Claude Desktop",
            App::ClaudeCode => "Claude Code",
            App::Codex => "Codex",
        }
    }
}

fn env_dir(k: &str) -> Option<PathBuf> {
    std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn on_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file())
}

const DESKTOP_CFG: &str = "claude_desktop_config.json";

/// Claude Desktop 的設定檔；沒裝回 None
pub fn claude_desktop_config() -> Option<PathBuf> {
    let roaming = env_dir("APPDATA").map(|d| d.join("Claude"));
    let names: Vec<String> = roaming.as_ref().and_then(|d| fs::read_dir(d).ok())
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    let marker = names.iter().find_map(|n| n.strip_prefix(".user-data-left.")).map(str::to_string);
    if let Some(data) = env_dir("LOCALAPPDATA").map(|d| d.join("Claude-Data")) {
        // 商店版：記號檔指名的那個子資料夾優先，否則挑設定檔最新的
        if let Some(d) = marker.as_ref().map(|m| data.join(m)).filter(|d| d.is_dir()) {
            return Some(d.join(DESKTOP_CFG));
        }
        let newest = fs::read_dir(&data).ok().into_iter().flatten().flatten().map(|e| e.path())
            .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("claude_")))
            .max_by_key(|d| fs::metadata(d.join(DESKTOP_CFG)).and_then(|m| m.modified()).ok());
        if let Some(d) = newest {
            return Some(d.join(DESKTOP_CFG));
        }
    }
    // 一般版：%APPDATA%\Claude 裡要有記號檔以外的東西才算裝著
    let d = roaming?;
    names.iter().any(|n| !n.starts_with(".user-data-left.")).then(|| d.join(DESKTOP_CFG))
}

/// Claude Desktop 正在執行嗎（商店版在 WindowsApps、一般版在 AnthropicClaude 底下；Claude Code 的 claude.exe 不在這兩處）
pub fn claude_desktop_running() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok && !found {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            if String::from_utf16_lossy(&e.szExeFile[..n]).eq_ignore_ascii_case("claude.exe") {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
                if !h.is_null() {
                    let mut buf = [0u16; 1024];
                    let mut len = buf.len() as u32;
                    if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0 {
                        let p = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
                        found = p.contains("\\windowsapps\\") || p.contains("\\anthropicclaude\\");
                    }
                    CloseHandle(h);
                }
            }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        found
    }
}

/// claude 指令（原生安裝是 %USERPROFILE%\.local\bin\claude.exe，npm 安裝在 PATH 上）
pub fn claude_cli() -> Option<PathBuf> {
    on_path(&["claude.exe", "claude.cmd"])
        .or_else(|| env_dir("USERPROFILE").map(|h| h.join(".local").join("bin").join("claude.exe")).filter(|p| p.is_file()))
}

/// Claude Code 的設定（只拿來顯示狀態；改設定用它自己的 claude mcp 指令）：有設 CLAUDE_CONFIG_DIR 就在那裡
fn claude_json() -> Option<PathBuf> {
    env_dir("CLAUDE_CONFIG_DIR").or_else(|| env_dir("USERPROFILE")).map(|h| h.join(".claude.json"))
}

/// Codex 的設定資料夾：有設 CODEX_HOME 就用它，否則 ~/.codex
fn codex_dir() -> Option<PathBuf> {
    env_dir("CODEX_HOME").or_else(|| env_dir("USERPROFILE").map(|h| h.join(".codex")))
}

fn codex_installed() -> bool {
    codex_dir().is_some_and(|d| d.is_dir()) || on_path(&["codex.exe", "codex.cmd"]).is_some()
}

/// 讀設定檔：沒有這個檔回 Ok(None)；有檔但讀不了或不是 UTF-8 回 Err（呼叫的人一律不准改它）
fn read_cfg(p: &Path) -> Result<Option<String>, String> {
    match fs::read(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(L!("無法讀取 {}：{}", "Can't read {}: {}", p.display(), e)),
        Ok(b) => String::from_utf8(b).map(|s| Some(s.trim_start_matches('\u{feff}').to_string()))
            .map_err(|_| L!("{} 不是 UTF-8 編碼，對號無法讀取，未變更", "{} is not UTF-8, so Dll-match left it unchanged", p.display())),
    }
}

fn same_path(a: &str, b: &str) -> bool {
    a.replace('/', "\\").eq_ignore_ascii_case(&b.replace('/', "\\"))
}

/// 這個 AI 程式現在的狀態
pub fn state(app: App, exe: &str) -> State {
    let from = |p: Option<PathBuf>, f: &dyn Fn(&str) -> State| match p.map(|p| read_cfg(&p)) {
        None | Some(Ok(None)) => State::Off,
        Some(Ok(Some(t))) => f(&t),
        Some(Err(_)) => State::Unreadable,
    };
    match app {
        App::ClaudeDesktop => match claude_desktop_config() {
            None => State::Missing,
            Some(p) => from(Some(p), &|t| json_state(t, exe)),
        },
        App::ClaudeCode if claude_cli().is_none() => State::Missing,
        App::ClaudeCode => match from(claude_json(), &|t| json_state(t, exe)) {
            State::Unreadable => State::Off, // 這個檔由 claude 自己的指令改，看不懂也不影響接上
            s => s,
        },
        App::Codex if !codex_installed() => State::Missing,
        App::Codex => from(codex_dir().map(|d| d.join("config.toml")), &|t| toml_state(t, exe)),
    }
}

fn not_installed(t: &str) -> String {
    L!("這台電腦未安裝 {}", "{} is not installed on this PC", t)
}

fn quit_desktop_first() -> String {
    L!("Claude Desktop 正在執行。請先把它完全結束（右下角系統匣的圖示也要按「結束」），再回到這裡操作；若在執行中修改，Claude Desktop 可能會覆寫這次的設定。",
       "Claude Desktop is running. Quit it completely first (including its icon in the notification area), then come back; it may overwrite the change while it's open.")
}

/// 接上（已經接了別的位置就改接這一支）；成功回「接下來要做什麼」那句話
pub fn connect(app: App, exe: &str) -> Result<String, String> {
    let t = app.title();
    match app {
        App::ClaudeDesktop => {
            let p = claude_desktop_config().ok_or_else(|| not_installed(t))?;
            if claude_desktop_running() {
                return Err(quit_desktop_first());
            }
            let old = read_cfg(&p)?.unwrap_or_default();
            let new = json_set(&old, exe).map_err(|e| bad_json(&p, &e))?;
            write_safely(&p, &keep_newlines(&old, &new))?;
            Ok(L!("已連接 {0}。開啟 {0} 後即可使用；在 {0} 的 Settings → Developer 看得到 dll-match。",
                  "Connected to {0}. Open {0} and it's ready; dll-match shows under Settings → Developer.", t))
        }
        App::ClaudeCode => {
            let cli = claude_cli().ok_or_else(|| not_installed(t))?;
            let _ = run(&cli, &["mcp", "remove", NAME, "--scope", "user"]); // 原本沒有會失敗，沒關係
            run(&cli, &["mcp", "add", "--scope", "user", NAME, "--", exe, "--mcp"])
                .map_err(|e| L!("{} 連接失敗（若先前連接過，原有設定可能已移除；請再試一次）：{}",
                                "Couldn't connect to {} (a previous entry may have been removed; click \"Connect\" again): {}", t, e))?;
            Ok(L!("已連接 {0}。重新啟動 {0} 後即可使用（可用 claude mcp list 確認）。", "Connected to {0}. Restart {0} to use it (check with claude mcp list).", t))
        }
        App::Codex => {
            let d = codex_dir().ok_or_else(|| L!("找不到使用者資料夾", "Can't find the user folder"))?;
            let p = d.join("config.toml");
            let old = read_cfg(&p)?.unwrap_or_default();
            // 拿掉我們認得的寫法後還看得到 dll-match：有別的寫法（行內表格、點號鍵…），再加會重複，Codex 會讀不了
            if other_form(&toml_remove(&old).unwrap_or_else(|| old.clone())) {
                return Err(L!("{} 裡已有其他寫法的 dll-match 設定，對號未變更；請用「進階：手動設定」自行修改。",
                              "{} already mentions dll-match in a form Dll-match doesn't recognize, so it was left unchanged; use \"Advanced: manual setup\".", p.display()));
            }
            fs::create_dir_all(&d).map_err(|e| e.to_string())?;
            write_safely(&p, &toml_set(&old, exe))?;
            Ok(L!("已連接 {0}。重新啟動 {0}（或 VS Code）後即可使用。", "Connected to {0}. Restart {0} (or VS Code) to use it.", t))
        }
    }
}

/// 拿掉（只拿掉 dll-match 這一項）
pub fn disconnect(app: App) -> Result<String, String> {
    let t = app.title();
    let done = L!("已從 {0} 移除對號，重新啟動 {0} 後生效。", "Removed from {0}. It stops using Dll-match after {0} restarts.", t);
    match app {
        App::ClaudeDesktop => {
            let Some(p) = claude_desktop_config() else { return Ok(done) };
            if claude_desktop_running() {
                return Err(quit_desktop_first());
            }
            let Some(old) = read_cfg(&p)? else { return Ok(done) };
            if let Some(new) = json_remove(&old).map_err(|e| bad_json(&p, &e))? {
                write_safely(&p, &keep_newlines(&old, &new))?;
            }
        }
        App::ClaudeCode => {
            let cli = claude_cli().ok_or_else(|| not_installed(t))?;
            run(&cli, &["mcp", "remove", NAME, "--scope", "user"]).map_err(|e| L!("{} 移除失敗：{}", "Couldn't remove from {}: {}", t, e))?;
        }
        App::Codex => {
            let Some(p) = codex_dir().map(|d| d.join("config.toml")) else { return Ok(done) };
            if let Some(new) = read_cfg(&p)?.and_then(|old| toml_remove(&old)) {
                write_safely(&p, &new)?;
            }
        }
    }
    Ok(done)
}

fn bad_json(p: &Path, e: &str) -> String {
    L!("無法解析設定檔的格式，未變更：{}（{}）。可以在 Claude Desktop 的 Settings → Developer → Edit Config 開啟檢視。",
       "Couldn't read the settings file, so it was left unchanged: {} ({}). You can open it from Claude Desktop: Settings → Developer → Edit Config.", p.display(), e)
}

/// 第一次改之前留一份原樣（之後不覆蓋）；寫到暫存檔、寫進磁碟後再換過去，換不過去原檔就不動
fn write_safely(p: &Path, body: &str) -> Result<(), String> {
    let side = |ext: &str| {
        let mut s = p.as_os_str().to_owned();
        s.push(ext);
        PathBuf::from(s)
    };
    let cant = |q: &Path, e: std::io::Error| {
        L!("無法寫入 {}：{}（檔案可能是唯讀、或正在被別的程式使用）", "Can't write {}: {} (the file may be read-only or in use)", q.display(), e)
    };
    let bak = side(".dll-match.bak");
    if p.is_file() && !bak.exists() {
        fs::copy(p, &bak).map_err(|e| cant(&bak, e))?;
    }
    let tmp = side(".dll-match.tmp");
    let write = || -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(body.as_bytes())?;
        f.sync_all()
    };
    write().and_then(|_| fs::rename(&tmp, p)).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        cant(p, e)
    })
}

fn keep_newlines(old: &str, new: &str) -> String {
    if old.contains("\r\n") { new.replace("\r\n", "\n").replace('\n', "\r\n") } else { new.to_string() }
}

/// 跑 claude 指令（不開黑窗，最多等 30 秒）。輸出寫到暫存檔再讀：用管線的話，輸出太長或孫行程握著管線會卡死
/// ponytail: 逾時只砍得到 claude（或 .cmd 的 cmd.exe），它自己再開的行程不管；實務上 mcp add/remove 一兩秒就結束
fn run(cli: &Path, args: &[&str]) -> Result<String, String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let log = std::env::temp_dir().join(format!("dll-match-claude-{}-{n}.txt", std::process::id()));
    let f = fs::File::create(&log).map_err(|e| e.to_string())?;
    let f2 = f.try_clone().map_err(|e| e.to_string())?;
    let spawned = Command::new(cli).args(args).stdin(Stdio::null()).stdout(f).stderr(f2).creation_flags(CREATE_NO_WINDOW).spawn();
    let result = (|| {
        let mut child = spawned.map_err(|e| e.to_string())?;
        let start = Instant::now();
        let status = loop {
            if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
                break s;
            }
            if start.elapsed() > Duration::from_secs(30) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(L!("等了 30 秒沒有回應", "no response after 30 seconds"));
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let out = String::from_utf8_lossy(&fs::read(&log).unwrap_or_default()).trim().chars().take(500).collect::<String>();
        if status.success() { Ok(out) } else { Err(out) }
    })();
    let _ = fs::remove_file(&log);
    result
}

// ---------------------------------------------------------------- 設定檔內容（純文字進、純文字出，方便測試）

/// JSON 設定（Claude Desktop、~/.claude.json）的 mcpServers.dll-match 指向哪
pub fn json_state(text: &str, exe: &str) -> State {
    if text.trim().is_empty() {
        return State::Off;
    }
    let Ok(v) = serde_json::from_str::<Value>(text) else { return State::Unreadable };
    match v.get("mcpServers").and_then(|m| m.get(NAME)).and_then(|s| s.get("command")).and_then(Value::as_str) {
        None => State::Off,
        Some(c) if same_path(c, exe) => State::On,
        Some(c) => State::Elsewhere(c.to_string()),
    }
}

/// 加上（或改成）mcpServers.dll-match，其他設定原樣保留
/// ponytail: serde_json 沒開 preserve_order，寫回去鍵會變字母順序（內容不變、有原樣備份）；真的在意再開那個功能
pub fn json_set(text: &str, exe: &str) -> Result<String, String> {
    let mut v: Value = if text.trim().is_empty() { json!({}) } else { serde_json::from_str(text).map_err(|e| e.to_string())? };
    let o = v.as_object_mut().ok_or("not a JSON object")?;
    let m = o.entry("mcpServers").or_insert_with(|| json!({})).as_object_mut().ok_or("mcpServers is not a JSON object")?;
    m.insert(NAME.into(), json!({ "command": exe, "args": ["--mcp"] }));
    Ok(serde_json::to_string_pretty(&v).map_err(|e| e.to_string())? + "\n")
}

/// 拿掉 mcpServers.dll-match；本來就沒有回 None（不用寫檔）
pub fn json_remove(text: &str) -> Result<Option<String>, String> {
    let mut v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let gone = v.get_mut("mcpServers").and_then(Value::as_object_mut).and_then(|m| m.remove(NAME)).is_some();
    if v.get("mcpServers").and_then(Value::as_object).is_some_and(|m| m.is_empty()) {
        v.as_object_mut().map(|o| o.remove("mcpServers")); // 只剩空的就整個拿掉，回到沒接過的樣子
    }
    Ok(if gone { Some(serde_json::to_string_pretty(&v).map_err(|e| e.to_string())? + "\n") } else { None })
}

/// TOML 的表格標題是不是我們那一段：Some(false) 是本身、Some(true) 是底下的子表格
fn our_table(line: &str) -> Option<bool> {
    let t = line.trim();
    if !t.starts_with('[') || t.starts_with("[[") {
        return None;
    }
    let inner: String = t[1..t.find(']')?].chars().filter(|c| !c.is_whitespace()).collect(); // 點的兩邊可以有空白
    ["mcp_servers.dll-match", "mcp_servers.\"dll-match\"", "mcp_servers.'dll-match'", "\"mcp_servers\".\"dll-match\"", "\"mcp_servers\".dll-match"]
        .iter()
        .find_map(|k| {
            let rest = inner.strip_prefix(k)?;
            if rest.is_empty() { Some(false) } else { rest.starts_with('.').then_some(true) }
        })
}

/// 拿掉我們認得的那段之後，還有沒有別的寫法在設定 dll-match 這個伺服器（行內表格 dll-match = {…}、點號鍵 mcp_servers.dll-match.command = …）
/// 只看鍵，不看值：信任過的資料夾 [projects.'C:\src\dll-match'] 這類不算
fn other_form(text: &str) -> bool {
    text.lines().any(|l| {
        let s: String = l.split('#').next().unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect();
        let key = |k: &str| s.strip_prefix(k).is_some_and(|r| r.starts_with('=') || r.starts_with('.'));
        ["dll-match", "\"dll-match\"", "'dll-match'"].iter().any(|k| key(k))
            || ["mcp_servers.dll-match", "mcp_servers.\"dll-match\"", "mcp_servers.'dll-match'"].iter().any(|k| s.starts_with(k) || s.starts_with(&format!("[{k}")))
    })
}

/// command = 後面的值：一般字串（跳脫跟 JSON 一樣）或原樣字串，後面可以接註解
fn toml_string(v: &str) -> Option<String> {
    let v = v.trim();
    if let Some(r) = v.strip_prefix('\'') {
        return r.find('\'').map(|e| r[..e].to_string());
    }
    let r = v.strip_prefix('"')?;
    let mut esc = false;
    let end = r.char_indices().find(|&(_, c)| {
        let hit = c == '"' && !esc;
        esc = c == '\\' && !esc;
        hit
    })?.0;
    serde_json::from_str(&v[..end + 2]).ok()
}

/// Codex 的 config.toml 裡 [mcp_servers.dll-match] 的 command 指向哪
pub fn toml_state(text: &str, exe: &str) -> State {
    let mut inside = false;
    for line in text.lines() {
        if line.trim_start().starts_with('[') {
            inside = our_table(line) == Some(false);
            continue;
        }
        let Some(v) = inside.then(|| line.trim().strip_prefix("command")).flatten().and_then(|r| r.trim_start().strip_prefix('=')) else { continue };
        let cmd = toml_string(v).unwrap_or_else(|| v.trim().to_string());
        return if same_path(&cmd, exe) { State::On } else { State::Elsewhere(cmd) };
    }
    State::Off
}

/// 拿掉 [mcp_servers.dll-match] 整段（到下一個表格標題為止）；本來就沒有回 None
/// ponytail: 只看每行開頭的 [，多行字串（''' 或 """）裡剛好有一行以 [ 開頭會判錯；Codex 設定實務上沒有這種寫法
pub fn toml_remove(text: &str) -> Option<String> {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let (mut out, mut skip, mut found) = (Vec::new(), false, false);
    for line in text.lines() {
        if line.trim_start().starts_with('[') {
            skip = our_table(line).is_some();
            found |= skip;
        }
        if !skip {
            out.push(line);
        }
    }
    if !found {
        return None;
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    let mut s = out.join(nl);
    if !s.is_empty() {
        s.push_str(nl);
    }
    Some(s)
}

/// 加在檔案最後面（已經有就先拿掉舊的）
pub fn toml_set(text: &str, exe: &str) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut s = toml_remove(text).unwrap_or_else(|| text.to_string());
    if !s.is_empty() {
        if !s.ends_with('\n') {
            s.push_str(nl);
        }
        s.push_str(nl);
    }
    // JSON 字串的跳脫寫法 TOML 也通用（反斜線、引號、中文都對）
    s + &format!("[mcp_servers.{NAME}]{nl}command = {}{nl}args = [\"--mcp\"]{nl}", Value::from(exe))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"D:\Tools\對號 Dll-match ｜ x\dll-match.exe";

    #[test]
    fn claude_desktop_json() {
        let old = r#"{"coworkUserFilesPath":"C:\\x","preferences":{"a":1,"t":1766241234567,"z":0.5},"mcpServers":{"tw-stock":{"command":"py"}}}"#;
        assert_eq!(json_state(old, EXE), State::Off);
        let new = json_set(old, EXE).unwrap();
        let v: Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["preferences"], json!({"a":1,"t":1766241234567u64,"z":0.5})); // 別的設定都還在、數字不變
        assert_eq!(v["coworkUserFilesPath"], "C:\\x");
        assert_eq!(v["mcpServers"]["tw-stock"]["command"], "py");
        assert_eq!(v["mcpServers"][NAME]["args"][0], "--mcp");
        assert_eq!(json_state(&new, EXE), State::On);
        assert_eq!(json_state(&new, &EXE.to_uppercase()), State::On); // 路徑大小寫不分
        assert_eq!(json_state(&new, r"C:\other\dll-match.exe"), State::Elsewhere(EXE.into()));
        let back = json_remove(&new).unwrap().unwrap();
        let v: Value = serde_json::from_str(&back).unwrap();
        assert!(v["mcpServers"].get(NAME).is_none() && v["mcpServers"]["tw-stock"].is_object());
        assert_eq!(json_remove(&back).unwrap(), None); // 沒有就不寫
        let only = json_set(r#"{"preferences":{"a":1}}"#, EXE).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&json_remove(&only).unwrap().unwrap()).unwrap(), json!({"preferences":{"a":1}})); // 拿掉後回到原樣
        assert_eq!(json_state(&json_set("", EXE).unwrap(), EXE), State::On); // 沒有設定檔也能接
        assert!(json_set("{壞掉", EXE).is_err() && json_set("[1]", EXE).is_err()); // 看不懂就不動
        assert_eq!(json_state("{壞掉", EXE), State::Unreadable);
    }

    #[test]
    fn codex_toml() {
        let old = "model = \"x\"\r\n\r\n[mcp_servers.node_repl]\r\ncommand = \"node\"\r\n\r\n[mcp_servers.node_repl.env]\r\nA = \"1\"\r\n";
        assert_eq!(toml_state(old, EXE), State::Off);
        let new = toml_set(old, EXE);
        assert!(new.starts_with(old) && new.contains("\r\n[mcp_servers.dll-match]\r\n")); // 加在最後面、換行照原檔
        assert_eq!(toml_state(&new, EXE), State::On);
        let moved = toml_set(&new, r"E:\新位置\dll-match.exe"); // 搬家：改成新的，不會有兩段
        assert_eq!(moved.matches("[mcp_servers.dll-match]").count(), 1);
        assert_eq!(toml_state(&moved, EXE), State::Elsewhere(r"E:\新位置\dll-match.exe".into()));
        assert_eq!(toml_remove(&moved).unwrap(), old); // 拿掉後跟原本一模一樣
        assert_eq!(toml_remove(old), None);
        // 別人手寫的：引號名稱、點旁邊有空白、子表格、原樣字串、標題和值後面有註解
        let hand = "[ mcp_servers . \"dll-match\" ] # 對號\ncommand = 'D:\\Tools\\dll-match.exe' # 舊的\n[mcp_servers.\"dll-match\".env]\nX = \"1\"\n[other]\nk = 1\n";
        assert_eq!(toml_state(hand, r"d:\tools\DLL-MATCH.exe"), State::On);
        assert_eq!(toml_remove(hand).unwrap(), "[other]\nk = 1\n");
        assert_eq!(toml_state("[mcp_servers.dll-match]\ncommand = \"C:\\\\a\\\\b.exe\" # x\n", r"C:\a\b.exe"), State::On);
        assert_eq!(our_table("[mcp_servers.dll-matcher]"), None); // 名字只是開頭一樣的不算
        assert_eq!(our_table("[[mcp_servers.dll-match]]"), None);
        assert_eq!(toml_set("", EXE).lines().next(), Some("[mcp_servers.dll-match]"));
        assert_eq!(toml_set("a = 1", EXE), format!("a = 1\n\n[mcp_servers.dll-match]\ncommand = {}\nargs = [\"--mcp\"]\n", Value::from(EXE))); // 沒有結尾換行也接得好
        // 認不出的寫法：拿掉後還看得到 dll-match，connect 會拒絕（這裡只測判斷依據）
        assert!(other_form("[mcp_servers]\ndll-match = { command = \"x\" }\n"));
        assert!(other_form("mcp_servers.dll-match.command = \"x\"\n"));
        assert!(other_form("[mcp_servers]\n\"dll-match\".command = \"x\"\n"));
        assert!(!other_form("[projects.'C:\\src\\dll-match']\ntrust_level = \"trusted\"\n# 用過 dll-match\nx = \"dll-match\"\n")); // 資料夾名、註解、值都不算
        assert_eq!(json_state("  \n", EXE), State::Off); // 空的設定檔＝還沒接
    }

    #[test]
    fn unreadable_file_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("dll-match-cfg-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        fs::write(&p, b"model = \"\xa4\xa4\xa4\xe5\"\n").unwrap(); // Big5 的「中文」：不是 UTF-8
        assert!(read_cfg(&p).is_err());
        assert_eq!(read_cfg(&dir.join("沒有這個檔.toml")).unwrap(), None);
        // 備份只在第一次留
        fs::write(&p, "a = 1\n").unwrap();
        write_safely(&p, "a = 2\n").unwrap();
        write_safely(&p, "a = 3\n").unwrap();
        assert_eq!(fs::read_to_string(dir.join("config.toml.dll-match.bak")).unwrap(), "a = 1\n");
        assert_eq!(fs::read_to_string(&p).unwrap(), "a = 3\n");
        assert!(!dir.join("config.toml.dll-match.tmp").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
