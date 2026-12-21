//! MCP 伺服器（stdio）：讓 Claude Code、Codex、Claude Desktop 這類 AI agent 直接呼叫「檢查一支程式」。
//! 程式加 --mcp 啟動：標準輸入一行一個 JSON-RPC 訊息，標準輸出一行回一個；不開視窗、不寫檔、不改任何東西。
//! 兩代用戶端都接：新版（2026-07-28，每個請求在 _meta 帶版本，有 server/discover）、舊版（2025-11-25 以前，先 initialize 握手）。
//! https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio
//! https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning
//! https://modelcontextprotocol.io/specification/2026-07-28/server/tools
//! https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle
//! ponytail: 一次處理一個請求，取消通知不理（一支程式通常一秒內查完）；要並行再改成每個請求一條執行緒

use std::io::{BufRead, Write};

use serde_json::{json, Value};

use crate::*;

const MODERN: [&str; 1] = ["2026-07-28"];
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"]; // 第一個是最新的
const TOOL: &str = "check_program";
const LIST_STEAM: &str = "list_steam_games";
const CHECK_STEAM: &str = "check_steam_game";

/// 跑 MCP 伺服器，直到用戶端關掉標準輸入。回傳結束碼
pub fn serve() -> i32 {
    let mut out = std::io::stdout();
    for line in std::io::stdin().lock().split(b'\n') {
        let Ok(line) = line else { break };
        let line = line.trim_ascii();
        if line.is_empty() {
            continue;
        }
        let reply = match serde_json::from_slice::<Value>(line) {
            Ok(msg) => handle(&msg),
            Err(e) => Some(err(Value::Null, -32700, &format!("Parse error: {e}"))),
        };
        // Value 印出來是一行、字串裡的換行會跳脫：符合「一個訊息一行」
        if let Some(r) = reply {
            if writeln!(out, "{r}").and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
    0
}

/// 處理一個訊息；通知（沒有 id）不回，回 None
pub fn handle(msg: &Value) -> Option<Value> {
    if !msg.is_object() {
        return Some(err(Value::Null, -32600, "Invalid Request")); // 含 2025-03-26 的批次陣列，沒有用戶端在用
    }
    let id = msg.get("id")?.clone();
    let Some(method) = msg["method"].as_str() else {
        return Some(err(id, -32600, "Invalid Request"));
    };
    let p = &msg["params"];
    let meta = &p["_meta"];
    let ver = meta["io.modelcontextprotocol/protocolVersion"].as_str();
    let modern = ver.is_some() || method == "server/discover";
    if ver.is_none() && (method == "server/discover" || meta.get("io.modelcontextprotocol/protocolVersion").is_some()) {
        return Some(err(id, -32602, "Missing or invalid _meta io.modelcontextprotocol/protocolVersion"));
    }
    if let Some(v) = ver {
        if !MODERN.contains(&v) && !LEGACY.contains(&v) {
            let data = json!({ "supported": versions(), "requested": v });
            return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32022, "message": "Unsupported protocol version", "data": data } }));
        }
        if meta.get("io.modelcontextprotocol/clientCapabilities").is_none() {
            return Some(err(id, -32602, "Missing _meta io.modelcontextprotocol/clientCapabilities"));
        }
    }
    let mut result = match method {
        "initialize" => {
            let want = p["protocolVersion"].as_str().unwrap_or("");
            let v = if LEGACY.contains(&want) { want } else { LEGACY[0] };
            json!({ "protocolVersion": v, "capabilities": { "tools": {} }, "serverInfo": server_info(), "instructions": instructions() })
        }
        "server/discover" => json!({ "supportedVersions": versions(), "capabilities": { "tools": {} }, "instructions": instructions() }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": [tool(), list_steam_tool(), check_steam_tool()] }),
        "tools/call" if p["name"].as_str() == Some(TOOL) => call(&p["arguments"]),
        "tools/call" if p["name"].as_str() == Some(LIST_STEAM) => list_steam(),
        "tools/call" if p["name"].as_str() == Some(CHECK_STEAM) => check_steam(&p["arguments"]),
        "tools/call" => return Some(err(id, -32602, &format!("Unknown tool: {}", p["name"]))),
        // 新版的訂閱串流：我們沒有會變的清單可以通知，確認時 notifications 給空的，之後也不送任何東西；
        // 這個請求不回應（串流一直開著，用戶端關掉標準輸入就結束）。https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/subscriptions
        "subscriptions/listen" if modern => {
            return Some(json!({ "jsonrpc": "2.0", "method": "notifications/subscriptions/acknowledged",
                                "params": { "_meta": { "io.modelcontextprotocol/subscriptionId": id }, "notifications": {} } }))
        }
        _ => return Some(err(id, -32601, &format!("Method not found: {method}"))),
    };
    if modern {
        result["resultType"] = json!("complete");
        result["_meta"] = json!({ "io.modelcontextprotocol/serverInfo": server_info() });
    }
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn versions() -> Vec<&'static str> {
    MODERN.iter().chain(&LEGACY).copied().collect()
}

fn err(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn server_info() -> Value {
    json!({ "name": "dll-match", "title": "對號 Dll-match", "version": env!("CARGO_PKG_VERSION") })
}

fn instructions() -> String {
    L!("程式打不開（0xc000007b、「找不到 xxx.dll」、「不是有效的應用程式」）時，用 check_program 檢查那支 .exe（給完整路徑）。Steam 的遊戲可以用 list_steam_games 找，再用 check_steam_game 說遊戲名稱查（有些遊戲從 Steam 開會沒反應、錯誤視窗不跳）。只讀檔案，不執行程式、不改任何東西。",
       "When a Windows program won't start (0xc000007b, \"xxx.dll was not found\", \"not a valid application\"), call check_program with the full path of its .exe. For Steam games, find them with list_steam_games and check one by name with check_steam_game (some games silently do nothing when started from Steam). Read-only: nothing is run or changed.")
}

fn tool() -> Value {
    json!({
        "name": TOOL,
        "title": L!("對號：查程式缺哪個 DLL", "Dll-match: check a program's DLLs"),
        "description": L!("讀一支 Windows 程式（.exe 或 .dll）的匯入表，照 Windows 找 DLL 的順序一個個找，回報找不到的、32／64 位元對不上的（0xc000007b）、檔案損毀的 DLL，以及各自怎麼補（例如該裝哪個 Visual C++ 可轉散發套件）。只讀檔案標頭，不執行那支程式、不載入 DLL、不改任何東西。回傳 JSON：problems（照嚴重度排，有 code 和說明）、minor（延遲載入，用到那個功能才會出錯）、dlls（只列有問題的和無法確認的，正常的只給個數 dlls_not_listed）、not_checked（這個檢查看不到的範圍）。",
                          "Reads a Windows program's (.exe or .dll) import tables, looks up every DLL in Windows' search order, and reports DLLs that are missing, 32/64-bit mismatched (0xc000007b) or damaged, with how to fix each (e.g. which Visual C++ Redistributable to install). Read-only: it reads file headers only; the program is not run, no DLL is loaded, nothing is changed. Returns JSON: problems (by severity, with code and text), minor (delay-loaded; fails only when that feature is used), dlls (only DLLs with problems or that couldn't be verified; healthy ones are only counted in dlls_not_listed), not_checked (what this check can't see)."),
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": L!("要檢查的程式完整路徑，例如 C:\\Games\\Foo\\foo.exe", "Full path of the program to check, e.g. C:\\Games\\Foo\\foo.exe") },
                "windows": { "type": "string", "description": L!("選填。要對照的 Windows：磁碟代號或 Windows 資料夾（例如接在這台的客人硬碟 E: 或 E:\\Windows）。不填就對照正在執行的這個 Windows",
                                                                  "Optional. The Windows to check against: a drive or Windows folder (e.g. another disk attached to this PC, E: or E:\\Windows). Defaults to the running Windows") }
            },
            "required": ["path"],
            "additionalProperties": false
        },
        "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
    })
}

fn read_only() -> Value {
    json!({ "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false })
}

fn list_steam_tool() -> Value {
    json!({
        "name": LIST_STEAM,
        "title": L!("列出這台的 Steam 遊戲", "List installed Steam games"),
        "description": L!("列出這台電腦（正在執行的 Windows）上裝的 Steam 遊戲：編號（appid）、名稱、資料夾。只讀 Steam 的設定檔。有些遊戲從 Steam 開會沒反應、錯誤視窗不跳，可以先用這個找到遊戲，再用 check_steam_game 查。",
                          "Lists the Steam games installed on this PC (the running Windows): appid, name and folder. Reads Steam's settings files only. Some games silently fail to start from Steam; find the game here, then check it with check_steam_game."),
        "inputSchema": { "type": "object", "additionalProperties": false },
        "annotations": read_only()
    })
}

fn check_steam_tool() -> Value {
    json!({
        "name": CHECK_STEAM,
        "title": L!("查一個 Steam 遊戲", "Check a Steam game"),
        "description": L!("用遊戲名稱（或 appid）找到這台的 Steam 遊戲，把它資料夾裡的程式（.exe）全部查一遍，回報哪支缺 DLL、位元不合、檔案損毀，各自怎麼補。有問題的程式給完整結果，沒問題的只給一行摘要。只讀檔案，不執行遊戲。",
                          "Finds an installed Steam game by name (or appid) and checks every program (.exe) in its folder for missing, 32/64-bit mismatched or damaged DLLs, with fixes. Programs with problems get full results; the rest get a one-line summary. Read-only: the game is not run."),
        "inputSchema": {
            "type": "object",
            "properties": { "game": { "type": "string", "description": L!("遊戲名稱（部分也可以）或 Steam 的 appid", "Game name (partial is fine) or Steam appid") } },
            "required": ["game"],
            "additionalProperties": false
        },
        "annotations": read_only()
    })
}

fn game_json(g: &crate::steam::SteamGame) -> Value {
    json!({ "appid": g.appid, "name": g.name, "folder": g.dir.display().to_string() })
}

fn ok_result(v: Value) -> Value {
    json!({ "content": [{ "type": "text", "text": v.to_string() }], "structuredContent": v, "isError": false })
}

fn list_steam() -> Value {
    let games = crate::steam::steam_games();
    let mut v = json!({ "count": games.len(), "games": games.iter().map(game_json).collect::<Vec<_>>() });
    if games.is_empty() {
        v["note"] = json!(L!("這台找不到 Steam 的遊戲庫（未安裝 Steam，或在 WinPE 裡）", "No Steam library found on this PC (Steam isn't installed, or this is WinPE)"));
    }
    ok_result(v)
}

/// 結果最多這麼長（字數）：Claude Code 單次 MCP 結果超過五萬字會改存成檔、預設上限約 2.5 萬 token
const MAX_STEAM_CHARS: usize = 40_000;

fn check_steam(args: &Value) -> Value {
    let q = match &args["game"] {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(), // appid 寫成數字也收
        _ => String::new(),
    };
    if q.is_empty() {
        return tool_err(L!("缺少 game（遊戲名稱或 appid）", "missing \"game\" (game name or appid)"));
    }
    let g = match crate::steam::find_one(&crate::steam::steam_games(), &q) {
        Ok(g) => g,
        Err(e) => return tool_err(e),
    };
    let g = &g;
    let exes = crate::steam::game_programs(&g.dir);
    if exes.is_empty() {
        return tool_err(L!("{} 的資料夾裡找不到程式：{}", "No programs found in {}'s folder: {}", g.name, g.dir.display()));
    }
    // 每支程式只給：程式、位元、問題、次要問題、看不到匯入表；「沒檢查到的範圍」整批只放一次。太長就截斷並說明
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (mut programs, mut bad, mut len, mut cut, mut not_checked) = (vec![], 0, 0, 0, Value::Null);
        for exe in &exes {
            let v = match pick_windows(exe, None) {
                Ok((win, live)) => {
                    let rep = check(exe, &Ctx::new(&win, live));
                    let j = rep.json();
                    if not_checked.is_null() {
                        not_checked = j["not_checked"].clone();
                    }
                    bad += usize::from(!rep.problems.is_empty());
                    let mut v = json!({ "program": exe.display().to_string(), "machine_text": j["program"]["machine_text"],
                                        "problem_count": rep.problems.len(), "imports_empty": rep.imports_empty() });
                    if !rep.problems.is_empty() {
                        v["problems"] = j["problems"].clone();
                    }
                    if !rep.minor.is_empty() {
                        v["minor"] = j["minor"].clone();
                    }
                    v
                }
                Err(e) => json!({ "program": exe.display().to_string(), "error": e }),
            };
            len += v.to_string().len();
            if len > MAX_STEAM_CHARS {
                cut += 1;
                continue;
            }
            programs.push(v);
        }
        let mut out = json!({ "game": game_json(g), "programs_checked": exes.len(), "programs_with_problems": bad, "programs": programs, "not_checked": not_checked });
        if cut > 0 {
            out["truncated"] = json!(L!("結果太長，後面 {} 支程式沒列出來；完整結果用命令列 --check-steam（每支存一份）", "Too long: {} more programs not listed; use --check-steam on the command line for full results (one file per program)", cut));
        }
        out
    }));
    match r {
        Ok(v) => ok_result(v),
        Err(_) => tool_err(L!("程式出錯了（請回報）", "internal error (please report)")),
    }
}

fn tool_err(text: String) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

fn call(args: &Value) -> Value {
    let Some(p) = args["path"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return tool_err(L!("缺少 path（要檢查的程式完整路徑）", "missing \"path\" (full path of the program to check)"));
    };
    let exe = std::path::absolute(p).unwrap_or_else(|_| p.into());
    if !exe.is_file() {
        return tool_err(L!("找不到檔案：{}", "file not found: {}", exe.display()));
    }
    let windows = args["windows"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Value, String> {
        let (win, live) = pick_windows(&exe, windows)?;
        Ok(slim(check(&exe, &Ctx::new(&win, live)).json()))
    }));
    match r {
        // 規格：有 structuredContent 時，同一份 JSON 也放一個文字區塊（給只看 content 的用戶端）
        Ok(Ok(v)) => json!({ "content": [{ "type": "text", "text": v.to_string() }], "structuredContent": v, "isError": false }),
        Ok(Err(e)) => tool_err(e),
        Err(_) => tool_err(L!("程式出錯了（請回報）", "internal error (please report)")),
    }
}

/// ponytail: 正常的 DLL 不回傳，只留個數（一支遊戲常常上百個，agent 只要看有問題的，也省 token）；要完整清單用命令列 --check 存的 JSON
fn slim(mut j: Value) -> Value {
    if let Some(a) = j["dlls"].as_array_mut() {
        let n = a.len();
        a.retain(|d| !matches!(d["status"].as_str(), Some("ok" | "api_set")));
        let hidden = n - a.len();
        j["dlls_not_listed"] = json!(hidden);
    }
    j
}
