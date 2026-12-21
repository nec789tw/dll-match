//! 對號 Dll-match 的核心：程式打不開（0xc000007b、「找不到 xxx.dll」）時，查一支程式要哪些 DLL、
//! 各在哪裡找到、是不是同樣 32／64 位元。只讀檔案（程式和 DLL 的標頭、匯入表），不執行那支程式、不載入任何 DLL、不改任何東西。
//! The core of Dll-match: reads a program's PE import tables, looks for every DLL the way Windows does,
//! and reports DLLs that are missing, 32/64-bit mismatched, damaged or unreadable. Read-only.
//!
//! 要檢查什麼參考 Dependencies（github.com/lucasg/Dependencies，MIT）；程式是自己寫的，沒有用它的原始碼。
//! 找 DLL 的順序照微軟文件「Dynamic-link library search order」的安全搜尋模式（預設開著）：
//! API set → KnownDLLs → 程式所在資料夾 → 系統資料夾 → 16 位元系統資料夾 → Windows 資料夾 → 目前資料夾（略過）→ PATH。
//! DLL 自己要的 DLL 也照同樣順序、在「程式所在資料夾」找，不是 DLL 自己的資料夾（同一份文件「Factors that affect searching」）。
//! https://learn.microsoft.com/en-us/windows/win32/dlls/dynamic-link-library-search-order
//!
//! 兩個版本共用這一份：開源版（本 repo 的 app/）、元新電腦店內工具碟的版本（另外引用本 crate）。

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::{HWND, SYSTEMTIME};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
use windows_sys::Win32::System::Registry::{RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Controls::Dialogs::*;

pub const SCHEMA: &str = "dll-match.report/1";
pub const X86: u16 = 0x014c;
pub const X64: u16 = 0x8664;
pub const ARM64: u16 = 0xaa64;
/// ponytail: 只往下追程式資料夾、PATH 裡的 DLL（第三方的），Windows 自己的 DLL 只看有沒有、位元對不對，不再往下追；
/// 遊戲、軟體自帶的 DLL 才是會出事的那層。要追系統 DLL 再放寬
const MAX_DEPTH: usize = 8;
const MAX_DLLS: usize = 3000;

// ---------------------------------------------------------------- 語言（中文／英文）

static EN: AtomicBool = AtomicBool::new(false);

/// 換語言（預設中文）。開源版照 Windows 介面語言設；店內版不設，一律中文
pub fn set_english(en: bool) {
    EN.store(en, Ordering::Relaxed);
}

pub fn is_zh() -> bool {
    !EN.load(Ordering::Relaxed)
}

/// Windows 介面語言是不是中文（主要語言代碼 0x04 = LANG_CHINESE，繁簡都算）
pub fn windows_is_chinese() -> bool {
    (unsafe { GetUserDefaultUILanguage() } & 0x3ff) == 0x04
}

/// 照目前語言挑一個字串：L!("中文 {}", "English {}", 參數…)，兩邊用同樣的參數（可以用 {0}、{1} 換順序）
#[macro_export]
macro_rules! L {
    ($zh:literal, $en:literal $(, $a:expr)* $(,)?) => {
        if $crate::is_zh() { format!($zh $(, $a)*) } else { format!($en $(, $a)*) }
    };
}

/// MCP 伺服器（--mcp）：讓 AI agent 直接呼叫檢查。放在 L! 後面才用得到它
pub mod mcp;
/// 視窗（左邊樹狀、右邊清單、下面說明），開源版和店內版共用
pub mod gui;
/// Steam 遊戲庫：用遊戲名稱選，不用自己找 exe
pub mod steam;
/// 一鍵把對號接到 Claude Desktop、Claude Code、Codex（「連接 AI 助手」視窗用）
pub mod connect;

pub fn w(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

pub fn arch_name(m: u16) -> String {
    match m {
        X86 => L!("32 位元（x86）", "32-bit (x86)"),
        X64 => L!("64 位元（x64）", "64-bit (x64)"),
        ARM64 => "ARM64".into(),
        0x01c4 => L!("ARM（32 位元）", "ARM (32-bit)"),
        0 => L!("不明", "unknown"),
        x => L!("其他（0x{:04x}）", "other (0x{:04x})", x),
    }
}

/// 32／64 位元的簡稱（給「裝 x86 版」這類句子用）
fn arch_short(m: u16) -> String {
    match m {
        X86 | X64 | ARM64 => arch_name(m),
        _ => L!("同樣位元數", "matching"),
    }
}

// ---------------------------------------------------------------- 讀 PE（只讀需要的幾段，遊戲主程式可能上百 MB）

fn u16a(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map_or(0, |x| u16::from_le_bytes([x[0], x[1]]))
}

fn u32a(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap()))
}

fn u64a(b: &[u8], o: usize) -> u64 {
    b.get(o..o + 8).map_or(0, |x| u64::from_le_bytes(x.try_into().unwrap()))
}

/// 開檔失敗（權限、被鎖住、路徑不見）的訊息前面加這個記號：跟「檔案損毀」分開，不叫人重裝
pub const CANT_OPEN: &str = "\u{1}";

/// 去掉 CANT_OPEN 記號，給人看
pub fn clean(e: &str) -> &str {
    e.trim_start_matches(CANT_OPEN)
}

struct Rd {
    f: File,
    len: u64,
}

impl Rd {
    fn open(p: &Path) -> Result<Rd, String> {
        let f = File::open(p).map_err(|e| format!("{CANT_OPEN}{}", L!("無法讀取檔案：{}", "can't open the file: {}", e)))?;
        let len = f.metadata().map_err(|e| format!("{CANT_OPEN}{}", L!("無法讀取檔案：{}", "can't open the file: {}", e)))?.len();
        Ok(Rd { f, len })
    }

    fn at(&mut self, off: u64, n: usize) -> Option<Vec<u8>> {
        if off.checked_add(n as u64)? > self.len {
            return None;
        }
        self.f.seek(SeekFrom::Start(off)).ok()?;
        let mut b = vec![0u8; n];
        self.f.read_exact(&mut b).ok()?;
        Some(b)
    }

    /// 以 0 結尾的 DLL 名稱（不會超過 260 字）
    fn name(&mut self, off: u64) -> Option<String> {
        let n = self.len.checked_sub(off)?.min(260) as usize;
        let b = self.at(off, n)?;
        let end = b.iter().position(|&c| c == 0)?;
        (end > 0).then(|| String::from_utf8_lossy(&b[..end]).into_owned())
    }
}

#[derive(Debug, Default)]
pub struct PeInfo {
    pub machine: u16,
    pub dotnet: bool,
    pub clr_flags: u32,       // .NET 標頭的旗標：第 0 位只有 IL（AnyCPU 的條件之一）、第 1 位一定要 32 位元
    pub imports: Vec<String>, // 一開就要載入的
    pub delay: Vec<String>,   // 延遲載入（用到那個功能才載入；找不到時程式可能照樣開得起來）
    pub warn: String,         // 匯入表讀到一半壞了這類（標頭是好的）
}

fn push_unique(v: &mut Vec<String>, n: String) {
    if !v.iter().any(|x| x.eq_ignore_ascii_case(&n)) {
        v.push(n);
    }
}

/// PE 的標頭和區段表（read_pe、version_info 共用）。格式照微軟「PE Format」文件：
/// DOS 標頭 0x3C 是 PE 標頭位置；COFF 標頭的 Machine、區段數、選用標頭大小；
/// 選用標頭 0x10B＝32 位元格式（PE32）、0x20B＝64 位元格式（PE32+）；資料目錄第 1 個是匯入表、第 2 個是資源、第 13 個是延遲載入、第 14 個是 .NET。
/// https://learn.microsoft.com/en-us/windows/win32/debug/pe-format
struct Layout {
    machine: u16,
    image_base: u64,
    headers: u64,                    // SizeOfHeaders：這之前的 RVA 等於檔案位置
    dirs: Vec<(u32, u32)>,           // 資料目錄：(RVA, 大小)
    secs: Vec<(u64, u64, u64, u64)>, // 區段：(記憶體位置, 記憶體大小, 檔案裡的大小, 檔案位置)
}

impl Layout {
    fn read(r: &mut Rd) -> Result<Layout, String> {
        let bad = || L!("不是 Windows 程式或 DLL（檔案損毀、下載不完整，或根本是別種檔案）",
                        "not a Windows program or DLL (damaged, incomplete download, or a different kind of file)");
        let broken = || L!("標頭不完整（檔案損毀）", "incomplete header (the file is damaged)");
        let dos = r.at(0, 64).ok_or_else(bad)?;
        if &dos[..2] != b"MZ" {
            return Err(bad());
        }
        let pe = u32a(&dos, 0x3c) as u64;
        let hdr = r.at(pe, 24).ok_or_else(bad)?;
        if &hdr[..4] != b"PE\0\0" {
            return Err(L!("不是 32／64 位元的 Windows 程式（可能是 DOS、16 位元的老程式，或檔案損毀）",
                          "not a 32/64-bit Windows program (maybe an old DOS or 16-bit program, or the file is damaged)"));
        }
        let machine = u16a(&hdr, 4);
        let nsec = (u16a(&hdr, 6) as usize).min(96);
        let opt_size = u16a(&hdr, 20) as usize;
        let opt = r.at(pe + 24, opt_size).ok_or_else(broken)?;
        let pe32p = match u16a(&opt, 0) {
            0x10b => false,
            0x20b => true,
            _ => return Err(L!("標頭格式不認得（檔案損毀）", "unknown header format (the file is damaged)")),
        };
        let at = if pe32p { 112 } else { 96 }; // 資料目錄從這裡開始；前 4 個 byte 是目錄個數
        if opt.len() < at {
            return Err(broken());
        }
        let ndir = (u32a(&opt, at - 4) as usize).min(16);
        let secs = r.at(pe + 24 + opt_size as u64, nsec * 40)
            .ok_or_else(|| L!("區段表不完整（檔案損毀）", "incomplete section table (the file is damaged)"))?
            .chunks(40).map(|s| (u32a(s, 12) as u64, u32a(s, 8) as u64, u32a(s, 16) as u64, u32a(s, 20) as u64)).collect();
        Ok(Layout {
            machine,
            image_base: if pe32p { u64a(&opt, 24) } else { u32a(&opt, 28) as u64 },
            headers: u32a(&opt, 60) as u64,
            dirs: (0..ndir).map(|i| (u32a(&opt, at + i * 8), u32a(&opt, at + i * 8 + 4))).collect(),
            secs,
        })
    }

    fn dir(&self, i: usize) -> u32 {
        self.dirs.get(i).map_or(0, |d| d.0)
    }

    /// RVA 換成檔案位置。ponytail: 檔案位置沒照 FileAlignment 往下對齊（極少數加殼程式才會不齊），遇到再補
    fn off(&self, rva: u32) -> Option<u64> {
        let rva = rva as u64;
        if rva < self.headers {
            return Some(rva);
        }
        let s = self.secs.iter().find(|s| rva >= s.0 && rva < s.0 + s.1.max(s.2))?;
        (rva - s.0 < s.2).then(|| s.3 + rva - s.0)
    }
}

/// 讀 PE 標頭和兩張匯入表
pub fn read_pe(p: &Path) -> Result<PeInfo, String> {
    let mut r = Rd::open(p)?;
    let pe = Layout::read(&mut r)?;
    let mut info = PeInfo { machine: pe.machine, dotnet: pe.dir(14) != 0, ..Default::default() };
    if info.dotnet {
        // .NET 標頭（IMAGE_COR20_HEADER）第 16 個 byte 起是旗標：只有 IL、沒要求 32 位元＝AnyCPU，64 位元 Windows 上跑 64 位元
        info.clr_flags = pe.off(pe.dir(14)).and_then(|o| r.at(o, 20)).map_or(0, |c| u32a(&c, 16));
    }

    // 一般匯入：每筆 20 bytes；第 12 個 byte 起是 DLL 名稱、第 16 個起是 FirstThunk，兩個有一個是 0 就結束。
    // 每一筆都用 RVA 換位置（表的結尾落在區段沒存進檔案的部分時，不會讀到別的區段）
    if pe.dir(1) != 0 {
        match pe.off(pe.dir(1)) {
            None => info.warn = L!("匯入表的位置不對（檔案損毀）", "the import table is in the wrong place (the file is damaged)"),
            Some(_) => {
                for i in 0..4096u32 {
                    let Some(d) = pe.off(pe.dir(1).wrapping_add(i * 20)).and_then(|o| r.at(o, 20)) else {
                        info.warn = L!("匯入表讀到一半斷了（檔案損毀或不完整）", "the import table ends early (the file is damaged or incomplete)");
                        break;
                    };
                    let name = u32a(&d, 12);
                    if name == 0 || u32a(&d, 16) == 0 {
                        break;
                    }
                    match pe.off(name).and_then(|o| r.name(o)) {
                        Some(n) => push_unique(&mut info.imports, n),
                        None => info.warn = L!("匯入表有一筆 DLL 名稱無法讀取（檔案損毀）", "a DLL name in the import table can't be read (the file is damaged)"),
                    }
                }
            }
        }
    }
    // 延遲載入：每筆 32 bytes；第 0 個是屬性、第 4 個是 DLL 名稱。名稱是 0 就結束。
    // 屬性第 0 位是 0：VC6 時代的舊格式，欄位放的是位址（VA）不是 RVA，要減掉載入位址
    if pe.dir(13) != 0 {
        match pe.off(pe.dir(13)) {
            None => info.warn = L!("延遲載入表的位置不對（檔案損毀）", "the delay-load table is in the wrong place (the file is damaged)"),
            Some(_) => {
                for i in 0..4096u32 {
                    let Some(d) = pe.off(pe.dir(13).wrapping_add(i * 32)).and_then(|o| r.at(o, 32)) else {
                        info.warn = L!("延遲載入表讀到一半斷了（檔案損毀或不完整）", "the delay-load table ends early (the file is damaged or incomplete)");
                        break;
                    };
                    let (attrs, name) = (u32a(&d, 0), u32a(&d, 4));
                    if name == 0 {
                        break;
                    }
                    let rva = if attrs & 1 == 1 { name } else { (name as u64).wrapping_sub(pe.image_base) as u32 };
                    match pe.off(rva).and_then(|o| r.name(o)) {
                        Some(n) => push_unique(&mut info.delay, n),
                        None => info.warn = L!("延遲載入表有一筆 DLL 名稱無法讀取（檔案損毀）", "a DLL name in the delay-load table can't be read (the file is damaged)"),
                    }
                }
            }
        }
    }
    Ok(info)
}

/// 檔案自己寫的版本資訊（檔案總管「內容 → 詳細資料」看到的那幾項）
#[derive(Debug, Default, Clone)]
pub struct VerInfo {
    pub company: String,
    pub product: String,
    pub description: String,
}

impl VerInfo {
    /// 給人看：「產品（公司）」，沒有產品名稱就用檔案描述
    pub fn who(&self) -> String {
        let p = if self.product.is_empty() { &self.description } else { &self.product };
        match (p.is_empty(), self.company.is_empty()) {
            (false, false) => L!("{}（{}）", "{} ({})", p, self.company),
            (false, true) => p.clone(),
            _ => self.company.clone(),
        }
    }

    pub fn microsoft(&self) -> bool {
        self.company.to_lowercase().contains("microsoft")
    }
}

/// 讀檔案裡的版本資訊（資源 RT_VERSION 的 StringFileInfo）。自己解析，不呼叫 GetFileVersionInfo：不把檔案載入本程式，PE 裡也不用多依賴 version.dll。
/// 資源目錄三層（類型 → 名稱 → 語言）照「PE Format」的 .rsrc 一節；版本資訊的結構照微軟「VS_VERSIONINFO」「StringFileInfo」「String」文件。
/// https://learn.microsoft.com/en-us/windows/win32/menurc/vs-versioninfo
pub fn version_info(p: &Path) -> Option<VerInfo> {
    let mut r = Rd::open(p).ok()?;
    let pe = Layout::read(&mut r).ok()?;
    if pe.dir(2) == 0 {
        return None;
    }
    let base = pe.off(pe.dir(2))?;
    let mut at = 0u64; // 相對資源區開頭
    for level in 0..3 {
        let hdr = r.at(base + at, 16)?;
        let n = (u16a(&hdr, 12) as usize + u16a(&hdr, 14) as usize).min(4096);
        let ents = r.at(base + at + 16, n * 8)?;
        let e = ents.chunks(8).find(|e| level > 0 || u32a(e, 0) == 16)?; // 第一層找類型 16（RT_VERSION），後兩層取第一個
        let to = u32a(e, 4);
        if (to & 0x8000_0000 != 0) != (level < 2) {
            return None; // 前兩層要指到下一層目錄、最後一層要指到資料
        }
        at = (to & 0x7fff_ffff) as u64;
    }
    let de = r.at(base + at, 16)?;
    let b = r.at(pe.off(u32a(&de, 0))?, (u32a(&de, 4) as usize).min(64 * 1024))?;
    let mut v = VerInfo::default();
    ver_walk(&b, 0, b.len(), 0, &mut v);
    (!v.company.is_empty() || !v.product.is_empty() || !v.description.is_empty()).then_some(v)
}

/// 版本資訊的每一塊：長度(2)、值的長度(2)、型態(2)、名稱（UTF-16，0 結尾）、補齊 4、值、補齊 4、子塊。
/// 第 0 層 VS_VERSION_INFO → 第 1 層 StringFileInfo → 第 2 層字串表（語言）→ 第 3 層各個字串
fn ver_walk(b: &[u8], mut p: usize, end: usize, depth: usize, v: &mut VerInfo) {
    let utf16 = |from: usize, to: usize| -> (String, usize) {
        let mut s = vec![];
        let mut k = from;
        while k + 2 <= to {
            let c = u16a(b, k);
            k += 2;
            if c == 0 {
                break;
            }
            s.push(c);
        }
        (String::from_utf16_lossy(&s).trim().to_string(), k)
    };
    while p + 6 <= end {
        let len = u16a(b, p) as usize;
        if len < 6 {
            break;
        }
        let node_end = (p + len).min(end);
        let (vlen, typ) = (u16a(b, p + 2) as usize, u16a(b, p + 4));
        let (key, k) = utf16(p + 6, node_end);
        let val = (k + 3) & !3;
        if depth == 3 {
            let (s, _) = utf16(val, node_end);
            let slot = match key.as_str() {
                "CompanyName" => Some(&mut v.company),
                "ProductName" => Some(&mut v.product),
                "FileDescription" => Some(&mut v.description),
                _ => None,
            };
            if let Some(slot) = slot.filter(|x| x.is_empty()) {
                *slot = s;
            }
        } else if depth != 1 || key == "StringFileInfo" {
            let kids = (val + if typ == 1 { vlen * 2 } else { vlen } + 3) & !3;
            ver_walk(b, kids, node_end, depth + 1, v);
        }
        p = (node_end + 3) & !3;
    }
}

// ---------------------------------------------------------------- 找 DLL

pub fn eq_path(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    n(a) == n(b)
}

/// 正在執行的這個 Windows 的 KnownDLLs（登錄檔）。Windows 對這些一律用系統資料夾那份，程式資料夾放同名的不會被載入。
/// ponytail: 只讀登錄檔列的；KnownDLLs 自己要的 DLL 實際上也算（微軟文件），沒列進來，遇到誤報再補
fn known_dlls() -> Option<HashSet<String>> {
    let mut k: HKEY = null_mut();
    let sub = w(r"SYSTEM\CurrentControlSet\Control\Session Manager\KnownDLLs");
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut k) } != 0 {
        return None;
    }
    let mut set = HashSet::new();
    for i in 0..1024u32 {
        let (mut name, mut data) = ([0u16; 256], [0u16; 520]);
        let (mut nl, mut dl, mut ty) = (name.len() as u32, (data.len() * 2) as u32, 0u32);
        let r = unsafe { RegEnumValueW(k, i, name.as_mut_ptr(), &mut nl, null(), &mut ty, data.as_mut_ptr().cast(), &mut dl) };
        if r == 259 {
            break; // ERROR_NO_MORE_ITEMS
        }
        if r != 0 || ty != REG_SZ {
            continue;
        }
        let vname = String::from_utf16_lossy(&name[..(nl as usize).min(name.len())]);
        if vname.to_lowercase().starts_with("dlldirectory") {
            continue; // DllDirectory、DllDirectory32 是資料夾，不是 DLL
        }
        let v = String::from_utf16_lossy(&data[..(dl as usize / 2).min(data.len())]);
        let v = v.trim_end_matches('\0').trim().to_lowercase();
        if !v.is_empty() {
            set.insert(v);
        }
    }
    unsafe { RegCloseKey(k) };
    Some(set)
}

/// 要對照的那個 Windows
pub struct Ctx {
    pub win: PathBuf,   // 例 C:\Windows、D:\Windows
    pub os64: bool,     // 有 SysWOW64＝64 位元 Windows
    pub os_arm64: bool, // ARM 版 Windows（System32\ntdll.dll 是 ARM64）：x64 程式可以用系統的 ARM64X DLL
    pub live: bool,     // 正在執行的這個 Windows：才讀得到 KnownDLLs 和 PATH
    known: Option<HashSet<String>>,
    path_dirs: Option<Vec<PathBuf>>,
}

/// System32 底下不重新導向的子資料夾（微軟「File System Redirector」文件）
const NO_REDIRECT: [&str; 6] = ["catroot", "catroot2", "driverstore", r"drivers\etc", "logfiles", "spool"];

impl Ctx {
    pub fn new(win: &Path, live: bool) -> Ctx {
        // ponytail: 用本工具自己的 PATH（就是這台的系統＋目前帳號的 PATH），不是那支程式啟動時的；差別極少。
        // 先剔掉不存在、連不上的資料夾：每找一個 DLL 都會試一次 PATH，連不上的網路路徑會讓檢查慢到像當掉。
        // KnownDLLs、PATH 這次執行只讀一次（一次查一整個遊戲時不用重來 30 次）
        static LIVE: std::sync::OnceLock<(Option<HashSet<String>>, Option<Vec<PathBuf>>)> = std::sync::OnceLock::new();
        let (known, path_dirs) = if live {
            LIVE.get_or_init(|| {
                let dirs = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).filter(|d| !d.as_os_str().is_empty() && d.is_dir()).collect());
                (known_dlls(), dirs)
            }).clone()
        } else {
            (None, None)
        };
        let os_arm64 = read_pe(&win.join("System32").join("ntdll.dll")).is_ok_and(|x| x.machine == ARM64);
        Ctx { win: win.to_path_buf(), os64: win.join("SysWOW64").is_dir(), os_arm64, live, known, path_dirs }
    }

    /// 系統資料夾：64 位元 Windows 上的 32 位元程式用 SysWOW64
    pub fn sys(&self, m: u16) -> PathBuf {
        self.win.join(if self.os64 && m == X86 { "SysWOW64" } else { "System32" })
    }

    /// 32 位元程式在 64 位元 Windows 上看到的 System32（含底下的子資料夾，例如 Wbem）其實是 SysWOW64（檔案系統重新導向）。
    /// https://learn.microsoft.com/en-us/windows/win32/winprog64/file-system-redirector
    pub fn redirect(&self, d: &Path, m: u16) -> PathBuf {
        if !(self.os64 && m == X86) {
            return d.to_path_buf();
        }
        let s32 = self.win.join("System32");
        let (ds, ss) = (d.to_string_lossy().to_lowercase(), s32.to_string_lossy().to_lowercase());
        let ds = ds.trim_end_matches('\\');
        if ds == ss {
            return self.sys(m);
        }
        match ds.strip_prefix(&format!(r"{ss}\")) {
            Some(rest) if !NO_REDIRECT.iter().any(|x| rest == *x || rest.starts_with(&format!(r"{x}\"))) => self.sys(m).join(rest),
            _ => d.to_path_buf(),
        }
    }

    fn find(&self, name: &str, app: &Path, m: u16) -> Option<(PathBuf, &'static str)> {
        let sys = self.sys(m);
        if self.known.as_ref().is_some_and(|k| k.contains(&name.to_lowercase())) {
            let p = sys.join(name);
            if p.is_file() {
                return Some((p, "known"));
            }
        }
        let mut dirs: Vec<(PathBuf, &'static str)> =
            vec![(app.to_path_buf(), "app"), (sys, "system"), (self.win.join("System"), "system16"), (self.win.clone(), "windows")];
        for d in self.path_dirs.iter().flatten() {
            dirs.push((self.redirect(d, m), "path"));
        }
        dirs.into_iter().find_map(|(d, k)| {
            let p = d.join(name);
            p.is_file().then_some((p, k))
        })
    }
}

fn place_name(p: &str) -> String {
    match p {
        "known" => L!("系統資料夾（Windows 固定用這份）", "the system folder (Windows always uses this copy)"),
        "app" => L!("程式資料夾", "the program folder"),
        "system" => L!("系統資料夾", "the system folder"),
        "system16" => r"Windows\System".into(),
        "windows" => L!("Windows 資料夾", "the Windows folder"),
        "path" => L!("PATH 裡的資料夾", "a PATH folder"),
        _ => String::new(),
    }
}

/// 系統資料夾、Windows 資料夾裡的（不是軟體自帶的）
fn in_windows(place: &str) -> bool {
    matches!(place, "known" | "system" | "system16" | "windows")
}

/// API set（系統虛擬 DLL）：Windows 只看開頭是不是 api- 或 ext-（微軟「Windows API sets」文件）
/// https://learn.microsoft.com/en-us/windows/win32/apiindex/windows-apisets
fn api_set(l: &str) -> bool {
    l.starts_with("api-") || l.starts_with("ext-")
}

/// VC++ 2005／2008 執行庫：正常裝在 Windows\WinSxS（side-by-side），不在系統資料夾，找不到不一定是缺
fn vc_sxs(l: &str) -> bool {
    ["msvcr80", "msvcp80", "msvcm80", "mfc80", "mfcm80", "atl80", "vcomp.", "msvcr90", "msvcp90", "msvcm90", "mfc90", "mfcm90", "atl90", "vcomp90"]
        .iter()
        .any(|p| l.starts_with(p))
}

/// 除錯版的 VC++ 執行庫（結尾多一個 d）：只有裝 Visual Studio 的電腦才有，可轉散發套件裡沒有
fn vc_debug(l: &str) -> bool {
    let s = l.trim_end_matches(".dll");
    s == "ucrtbased"
        || (s.ends_with('d')
            && ["msvcp", "msvcr", "vcruntime", "concrt", "mfc", "vccorlib"].iter().any(|k| s.starts_with(k))
            && s.chars().any(|c| c.is_ascii_digit()))
}

/// 常見的缺檔該裝什麼。ponytail: 只放不會再變的老執行庫（VC++ 2010～2022、DirectX 9 舊元件、UCRT），不建軟體型號表
fn hint(l: &str, m: u16) -> Option<String> {
    let a = arch_short(m);
    let starts = |ps: &[&str]| ps.iter().any(|p| l.starts_with(p));
    if vc_debug(l) {
        return Some(L!("這是「除錯版」的 Visual C++ 執行庫，只有裝 Visual Studio 的電腦才有，可轉散發套件裡沒有：這支程式是開發中的除錯版，要跟作者要正式版",
                       "This is a DEBUG Visual C++ runtime. It only exists on PCs with Visual Studio installed and is not in the redistributable: this program is a debug build, ask its author for a release build"));
    }
    let redist = format!("vc_redist.{}.exe", if m == X86 { "x86" } else if m == ARM64 { "arm64" } else { "x64" });
    if starts(&["msvcp140", "vcruntime140", "concrt140", "vccorlib140", "mfc140", "vcomp140"]) {
        return Some(L!("這是 Visual C++ 2015～2022 執行庫：裝 Microsoft Visual C++ 可轉散發套件 {} 版（{}）",
                       "This is the Visual C++ 2015-2022 runtime: install the Microsoft Visual C++ Redistributable, {} ({})", a, redist));
    }
    if l.starts_with("api-ms-win-crt-") || l == "ucrtbase.dll" {
        return Some(L!("這是 Universal C Runtime（Windows 10 起內建）：舊版 Windows 要裝 KB2999226 更新，或 Microsoft Visual C++ 2015～2022 可轉散發套件 {} 版（{}）",
                       "This is the Universal C Runtime (built into Windows 10 and later): on older Windows install update KB2999226, or the Microsoft Visual C++ 2015-2022 Redistributable, {} ({})", a, redist));
    }
    for (p, y) in [("120", "2013"), ("110", "2012"), ("100", "2010")] {
        if ["msvcr", "msvcp", "mfc", "vcomp", "atl"].iter().any(|k| l.starts_with(&format!("{k}{p}"))) {
            return Some(L!("這是 Visual C++ {} 執行庫：裝 Microsoft Visual C++ {} 可轉散發套件 {} 版",
                           "This is the Visual C++ {} runtime: install the Microsoft Visual C++ {} Redistributable, {}", y, y, a));
        }
    }
    if starts(&["d3dx9_", "d3dx10_", "d3dx11_", "xinput1_1", "xinput1_2", "xinput1_3", "xaudio2_", "x3daudio1_", "xapofx1_", "d3dcsx_", "d3dcompiler_3", "d3dcompiler_4"])
        && !starts(&["d3dcompiler_47", "xaudio2_8", "xaudio2_9"])
    {
        return Some(L!("這是 DirectX 9.0c 的舊元件（Windows 10／11 沒內建）：用 DirectX End-User Runtime（directx_Jun2010_redist.exe）補，32／64 位元會一起裝",
                       "This is a legacy DirectX 9.0c component (not built into Windows 10/11): install the DirectX End-User Runtime (directx_Jun2010_redist.exe), which installs both 32- and 64-bit"));
    }
    // 不是微軟的公用元件：只放查得到官方說明的
    // PhysX System Software；2007 年以前的遊戲另要 Legacy 版 https://www.nvidia.com/en-us/drivers/physx/physx-9-13-0604-legacy-driver/
    if starts(&["physxloader", "physxcore", "physxdevice", "physxcooking", "physxupdateloader"]) {
        return Some(L!("這是 NVIDIA PhysX（物理效果）系統元件：到 NVIDIA 官網下載安裝「PhysX System Software」；2007 年以前的老遊戲還要另外裝「PhysX Legacy System Software」",
                       "This is an NVIDIA PhysX (physics) system component: install \"PhysX System Software\" from NVIDIA's website; games from 2007 and earlier also need \"PhysX Legacy System Software\""));
    }
    // openal.org 下載頁只列了「OpenAL 1.1 Windows Installer」，沒寫裝了哪些檔，所以寫「可以試」 https://www.openal.org/downloads/
    if l == "openal32.dll" || l == "wrap_oal.dll" {
        return Some(L!("這是 OpenAL（遊戲音效）元件：很多遊戲自己附，先重裝或修復遊戲；不行可以試 openal.org 的「OpenAL 1.1 Windows Installer」",
                       "This is an OpenAL (game audio) component: many games ship their own, so reinstall or repair the game first; otherwise try the \"OpenAL 1.1 Windows Installer\" from openal.org"));
    }
    // nvcuda：NVIDIA CUDA FAQ（隨標準驅動安裝）https://developer.nvidia.com/cuda/faq ；NVAPI：https://github.com/NVIDIA/nvapi
    if ["nvcuda.dll", "nvapi.dll", "nvapi64.dll"].contains(&l) {
        return Some(L!("這是 NVIDIA 顯示卡驅動附的元件：到 NVIDIA 官網裝或更新顯示卡驅動；這台沒有 NVIDIA 顯示卡就不會有這個檔，需要它的程式要在有 NVIDIA 顯示卡的電腦上跑",
                       "This comes with the NVIDIA graphics driver: install or update the driver from NVIDIA's website; PCs without an NVIDIA graphics card won't have it, so programs that need it require one"));
    }
    // Windows N 版沒有媒體元件，要裝 Media Feature Pack https://learn.microsoft.com/en-us/answers/questions/5915168/mfplat-dll-missing-install-media-feature-pack
    if starts(&["mfplat", "mfreadwrite", "wmvcore"]) {
        return Some(L!("這是 Windows 的媒體元件：Windows「N 版」預設沒裝，到「設定 → 應用程式 → 選用功能 → 新增功能」裝「Media Feature Pack」，裝完重新開機",
                       "This is a Windows media component: Windows \"N\" editions don't include it. Go to Settings → Apps → Optional features → Add a feature, install \"Media Feature Pack\", then restart"));
    }
    // DirectX 12 在 Windows 7 上沒有（除非遊戲自己附 D3D12On7）https://learn.microsoft.com/en-us/samples/microsoft/directx-graphics-samples/d3d12-12-on-7-sample-win32/
    if l == "d3d12.dll" {
        return Some(L!("這是 DirectX 12：Windows 10 以上才有。Windows 7 要升級 Windows，或看遊戲有沒有提供 Windows 7 版",
                       "This is DirectX 12, which comes with Windows 10 and later. On Windows 7, upgrade Windows or check whether the game offers a Windows 7 version"));
    }
    // vulkan-1：Khronos https://www.khronos.org/blog/vulkan-runtime-and-loader-security-on-windows-os
    // OpenCL：Khronos ICD 安裝準則 https://github.com/KhronosGroup/OpenCL-Docs/blob/main/OpenCL_ICD_Installation.txt
    if l == "vulkan-1.dll" || l == "opencl.dll" {
        return Some(L!("這是 Vulkan／OpenCL 的載入程式，通常跟顯示卡驅動一起裝：到顯示卡廠商（NVIDIA、AMD、Intel）官網更新驅動",
                       "This is the Vulkan/OpenCL loader, usually installed with the graphics driver: update the driver from the graphics card maker's website (NVIDIA, AMD, Intel)"));
    }
    None
}

/// 顯示卡驅動、系統元件附的（PhysX 系統元件、nvcuda、nvapi、vulkan-1、OpenCL）：驗證遊戲、重裝遊戲補不回來，不寫那兩句
fn driver_part(l: &str) -> bool {
    ["physxloader", "physxcore", "physxdevice", "physxcooking", "physxupdateloader", "nvcuda.dll", "nvapi.dll", "nvapi64.dll", "vulkan-1.dll", "opencl.dll"]
        .iter()
        .any(|p| l.starts_with(p))
}

/// 名字看得出是微軟的執行庫（缺檔時沒有檔案可以讀公司名稱，只能看名字）
fn ms_name(l: &str) -> bool {
    vc_debug(l) || vc_sxs(l)
        || ["msvc", "vcruntime", "concrt", "vccorlib", "mfc", "vcomp", "atl1", "ucrtbase", "api-ms-", "ext-ms-", "d3dx", "xinput", "xaudio", "x3daudio", "xapofx", "d3dcsx",
            "d3dcompiler", "d3d12", "dxcompiler", "dxil", "mfplat", "mfreadwrite", "wmvcore", "msxml"]
            .iter()
            .any(|p| l.starts_with(p))
}

/// 程式是哪個遊戲平台裝的（看資料夾）："steam"、"epic"、""。
/// Steam 的遊戲在遊戲庫的 steamapps\common 底下 https://help.steampowered.com/en/faqs/view/4BD4-4528-6B2E-8327
/// Epic 預設裝在 C:\Program Files\Epic Games 底下 https://www.epicgames.com/help/en-US/c-Category_EpicGamesStore/c-EpicGamesStore_LauncherSupport/how-to-move-an-installed-game-from-the-epic-games-launcher-to-another-directory-on-your-computer-a000084687
/// ponytail: Epic 改過安裝位置就認不出來（官方沒寫遊戲資料夾裡有什麼記號），只能給通用的補法
pub fn store_of(exe: &Path) -> &'static str {
    let s = exe.to_string_lossy().to_lowercase().replace('/', r"\");
    if s.contains(r"\steamapps\common\") {
        "steam"
    } else if s.contains(r"\epic games\") && !s.contains(r"\epic games\launcher\") && !s.contains(r"\epic games\ue_") {
        "epic"
    } else {
        ""
    }
}

#[derive(Debug)]
pub struct Hit {
    pub name: String,
    pub by: String,           // 誰要用它
    pub delay: bool,          // 延遲載入（或只有延遲載入的 DLL 要它）
    pub status: &'static str, // ok／missing／wrong_arch／bad_file／unreadable／api_set／sxs
    pub path: String,
    pub place: &'static str,
    pub machine: u16,
    pub note: String,
    pub company: String, // 有問題的那份檔案自己寫的公司、產品（讀得到才有）
    pub product: String,
    pub fix: String,     // 問題清單裡那一句（有問題才有）
    pub extra: String,   // 不是微軟的 DLL 多給的說明（誰做的、誰要用、遊戲平台怎麼修、別去 DLL 下載網站）
}

pub struct Report {
    pub exe: PathBuf,
    pub win: PathBuf,
    pub os64: bool,
    pub os_arm64: bool,
    pub live: bool,
    pub known_n: Option<usize>,
    pub path_n: Option<usize>,
    pub machine: u16,
    pub dotnet: bool,
    pub anycpu: bool, // .NET AnyCPU：64 位元 Windows 上跑 64 位元
    pub exe_err: String,
    pub hits: Vec<Hit>,
    pub problems: Vec<(String, String)>, // (代碼, 白話)；照嚴重度排
    pub minor: Vec<(String, String)>,    // 延遲載入的：用到那個功能才會出錯
    pub truncated: bool,
    pub time: String,
    pub company: String,      // 程式自己寫的公司、產品
    pub product: String,
    pub store: &'static str,  // 遊戲平台：steam、epic、空的
    pub children: HashMap<String, Vec<(String, bool)>>, // 誰要用誰：小寫檔名 → [(DLL, 延遲載入)]；只有程式和往下追的 DLL
}

/// 本機時間（Windows 的 GetLocalTime，不會失敗）。店內版在 PE 裡時區不可靠，自己另外蓋掉
pub fn now_local() -> String {
    let mut t: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// 檢查一支程式。exe 可以是 .exe 或 .dll
pub fn check(exe: &Path, ctx: &Ctx) -> Report {
    let mut rep = Report {
        exe: exe.to_path_buf(), win: ctx.win.clone(), os64: ctx.os64, os_arm64: ctx.os_arm64, live: ctx.live,
        known_n: ctx.known.as_ref().map(|k| k.len()), path_n: ctx.path_dirs.as_ref().map(|p| p.len()),
        machine: 0, dotnet: false, anycpu: false, exe_err: String::new(), hits: vec![], problems: vec![], minor: vec![], truncated: false,
        time: now_local(), company: String::new(), product: String::new(), store: store_of(exe), children: HashMap::new(),
    };
    let me = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if exe.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
        rep.exe_err = L!("這是捷徑，不是程式", "this is a shortcut, not a program");
        rep.problems.push(("PROGRAM_SHORTCUT".into(), L!("{} 是捷徑，不是程式本身：在捷徑上按右鍵 →「開啟檔案位置」找到真正的 .exe 再拖進來；或按「選擇程式…」選這個捷徑，會自動換成真正的程式。",
                                                        "{} is a shortcut, not the program itself: right-click it → \"Open file location\" to find the real .exe and drop that in, or pick the shortcut with \"Choose program…\", which follows it automatically.", me)));
        return rep;
    }
    let info = match read_pe(exe) {
        Ok(i) => i,
        Err(e) if e.starts_with(CANT_OPEN) => {
            rep.exe_err = clean(&e).to_string();
            rep.problems.push(("PROGRAM_UNREADABLE".into(), L!("{} 無法讀取（{}）：多半是權限不夠或檔案被鎖住，不代表程式損毀。可以對本工具按右鍵「以系統管理員身分執行」再試。",
                                                              "Can't read {} ({}): usually missing permission or a locked file, not a broken program. Try right-click → \"Run as administrator\" on this tool.", me, clean(&e))));
            return rep;
        }
        Err(e) => {
            rep.exe_err = e.clone();
            rep.problems.push(("PROGRAM_BAD".into(), L!("{} 的檔案格式無法辨識：{}。重新安裝那個軟體（或重新下載）。", "{} itself can't be read: {}. Reinstall (or re-download) that software.", me, e)));
            return rep;
        }
    };
    let m = info.machine;
    rep.machine = m;
    if let Some(v) = version_info(exe) {
        rep.company = v.company;
        rep.product = if v.product.is_empty() { v.description } else { v.product };
    }
    rep.dotnet = info.dotnet;
    rep.anycpu = info.dotnet && m == X86 && info.clr_flags & 1 != 0 && info.clr_flags & 2 == 0;
    if !info.warn.is_empty() {
        rep.problems.push(("PROGRAM_DAMAGED".into(), L!("{} 本身的檔案有問題：{}。重新安裝那個軟體（或重新下載）。", "{} itself is damaged: {}. Reinstall (or re-download) that software.", me, info.warn)));
    }
    // 這台 Windows 根本跑不了這種程式：只講這一條就好，下面的 DLL 一定全部對不上，列出來只是吵
    let cant_run = if !ctx.os64 && m == X64 {
        Some(("PROGRAM_64_ON_32", L!("{} 是 64 位元程式，這個 Windows 是 32 位元的：開不了，要裝 64 位元 Windows 或改用 32 位元版的軟體。",
                                      "{} is a 64-bit program and this Windows is 32-bit: it can't run. Install 64-bit Windows or use the 32-bit version of the software.", me)))
    } else if m == ARM64 && !ctx.os_arm64 {
        Some(("PROGRAM_ARCH", L!("{} 是 ARM 電腦（例如 Snapdragon 筆電）用的程式，這台不是 ARM 版 Windows：開不了，要下載一般（x64／x86）版。",
                                  "{} is built for ARM PCs and this is not ARM Windows: it can't run. Download the regular (x64/x86) version.", me)))
    } else if ![X86, X64, ARM64].contains(&m) {
        Some(("PROGRAM_ARCH", L!("{} 是 {} 的程式，一般電腦跑不了。", "{} is built for {}, which ordinary PCs can't run.", me, arch_name(m))))
    } else {
        None
    };
    if let Some((c, t)) = cant_run {
        rep.problems.push((c.into(), t));
        return rep;
    }
    let app = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let sys = ctx.sys(m);
    let deps = |i: &PeInfo| -> Vec<(String, bool)> { i.imports.iter().map(|n| (n.clone(), false)).chain(i.delay.iter().map(|n| (n.clone(), true))).collect() };
    rep.children.insert(me.to_lowercase(), deps(&info));

    // 先走完一開就要載入的（一般匯入），再走延遲載入的：一般匯入碰得到的 DLL 一定先被看到，不會被誤標成「次要」
    let mut q: VecDeque<(String, String, usize)> = info.imports.iter().map(|n| (n.clone(), me.clone(), 1)).collect();
    let mut qd: VecDeque<(String, String, usize)> = info.delay.iter().map(|n| (n.clone(), me.clone(), 1)).collect();
    let mut seen: HashSet<String> = HashSet::new();
    loop {
        let (item, delay) = match q.pop_front() {
            Some(x) => (x, false),
            None => match qd.pop_front() {
                Some(x) => (x, true),
                None => break,
            },
        };
        let (name, by, depth) = item;
        let l = name.to_lowercase();
        if !seen.insert(l.clone()) {
            continue;
        }
        if rep.hits.len() >= MAX_DLLS {
            rep.truncated = true;
            break;
        }
        let mut h = Hit { name: name.clone(), by, delay, status: "ok", path: String::new(), place: "", machine: 0, note: String::new(),
                          company: String::new(), product: String::new(), fix: String::new(), extra: String::new() };
        // UCRT 在 Windows 10 以前不是內建的（微軟「Universal CRT deployment」）：系統資料夾沒有 ucrtbase.dll 就是沒裝
        // https://learn.microsoft.com/en-us/cpp/windows/universal-crt-deployment
        if l.starts_with("api-ms-win-crt-") && !sys.join("ucrtbase.dll").is_file() && ctx.find(&name, &app, m).is_none() {
            h.status = "missing";
            h.note = hint(&l, m).unwrap_or_default();
            rep.hits.push(h);
            continue;
        }
        if api_set(&l) {
            h.status = "api_set";
            h.note = L!("系統虛擬 DLL（API set），Windows 內部對應，不用找檔", "virtual system DLL (API set), mapped inside Windows; no file needed");
            rep.hits.push(h);
            continue;
        }
        match ctx.find(&name, &app, m) {
            None if vc_sxs(&l) && !vc_debug(&l) => {
                h.status = "sxs";
                h.note = L!("Visual C++ 2005／2008 執行庫，正常裝在 Windows\\WinSxS，這裡沒檢查。程式說找不到時，裝 Microsoft Visual C++ 2005／2008 可轉散發套件 {} 版",
                            "Visual C++ 2005/2008 runtime, normally installed in Windows\\WinSxS; not checked here. If the program says it's missing, install the Microsoft Visual C++ 2005/2008 Redistributable, {}", arch_short(m));
            }
            None => {
                h.status = "missing";
                h.note = hint(&l, m).unwrap_or_default();
            }
            Some((p, place)) => {
                h.path = p.display().to_string();
                h.place = place;
                match read_pe(&p) {
                    Err(e) if e.starts_with(CANT_OPEN) => {
                        h.status = "unreadable";
                        h.note = clean(&e).to_string();
                    }
                    Err(e) => {
                        h.status = "bad_file";
                        h.note = e;
                    }
                    // ARM 版 Windows 的系統 DLL 是 ARM64X，檔頭寫 ARM64 但 x64 程式可以用（微軟「Arm64X PE files」文件）
                    // https://learn.microsoft.com/en-us/windows/arm/arm64x-pe
                    Ok(d) if ctx.os_arm64 && m == X64 && d.machine == ARM64 && in_windows(place) => {
                        h.machine = d.machine;
                        h.note = L!("ARM 版 Windows 的系統 DLL（x64 程式也能用）", "system DLL of ARM Windows (usable by x64 programs)");
                    }
                    Ok(d) => {
                        h.machine = d.machine;
                        if d.machine != m {
                            h.status = "wrong_arch";
                            // 系統資料夾有沒有對的那份：有的話把這份移開就會改用系統的
                            let alt = sys.join(&name);
                            h.note = if !in_windows(place) && read_pe(&alt).is_ok_and(|x| x.machine == m) {
                                L!("系統資料夾 {} 有對的版本：把這份移到別處（先備份）就會改用系統那份",
                                   "The system folder has a matching copy ({}): move this one away (keep a backup) and Windows will use the system copy", alt.display())
                            } else if let Some(x) = hint(&l, m) {
                                x
                            } else if in_windows(place) {
                                L!("放在 Windows 資料夾裡的這份位元不對：是 Windows 本身的檔案就用系統管理員命令提示字元跑 sfc /scannow 修復；是某個軟體放進去的就重裝那個軟體（換成 {} 的版本）",
                                   "This copy inside the Windows folder has the wrong bitness: if it's a Windows file, run sfc /scannow in an administrator Command Prompt; if some software put it there, reinstall that software ({} version)", arch_short(m))
                            } else {
                                L!("換成 {} 的版本（重新安裝那個軟體，或從同一個軟體的安裝檔取出）",
                                   "Replace it with the {} version (reinstall the software, or take it from the same software's installer)", arch_short(m))
                            };
                        } else if !d.warn.is_empty() {
                            h.status = "bad_file";
                            h.note = d.warn.clone();
                        } else if (place == "app" || place == "path") && depth < MAX_DEPTH {
                            rep.children.insert(l.clone(), deps(&d));
                            for n in &d.imports {
                                if delay { &mut qd } else { &mut q }.push_back((n.clone(), name.clone(), depth + 1));
                            }
                            for n in &d.delay {
                                qd.push_back((n.clone(), name.clone(), depth + 1));
                            }
                        }
                    }
                }
            }
        }
        rep.hits.push(h);
    }

    // 不是 Windows／微軟的 DLL 出問題：寫出檔案是誰家的、要它的是哪個軟體、遊戲平台怎麼修，提醒別去 DLL 下載網站抓
    let paths: HashMap<String, String> = rep.hits.iter().filter(|h| !h.path.is_empty()).map(|h| (h.name.to_lowercase(), h.path.clone())).collect();
    let store = rep.store;
    for h in rep.hits.iter_mut().filter(|h| matches!(h.status, "missing" | "wrong_arch" | "bad_file")) {
        let own = if h.path.is_empty() { None } else { version_info(Path::new(&h.path)) };
        if let Some(v) = &own {
            h.company = v.company.clone();
            h.product = if v.product.is_empty() { v.description.clone() } else { v.product.clone() };
        }
        let microsoft = in_windows(h.place) || own.as_ref().map_or_else(|| ms_name(&h.name.to_lowercase()), VerInfo::microsoft);
        if microsoft {
            continue;
        }
        let mut extra = vec![];
        if let Some(v) = &own {
            extra.push(L!("這份檔案的資訊：{}", "This file says it is: {}", v.who()));
        }
        let system_part = driver_part(&h.name.to_lowercase()) && h.place != "app"; // 遊戲資料夾裡那份壞了還是要驗證遊戲
        let by_path = if h.by.eq_ignore_ascii_case(&me) { Some(exe.display().to_string()) } else { paths.get(&h.by.to_lowercase()).cloned() };
        if let Some(v) = by_path.and_then(|p| version_info(Path::new(&p))).filter(|v| !v.microsoft() && !system_part) {
            extra.push(L!("需要它的 {} 是 {}：重新安裝或修復這個軟體", "{}, which needs it, is {}: reinstall or repair that software", h.by, v.who()));
        }
        match if system_part { "" } else { store } {
            // https://help.steampowered.com/en/faqs/view/0C48-FCBD-DA71-93EB
            "steam" => extra.push(L!("這是 Steam 的遊戲：在 Steam 遊戲庫對遊戲按右鍵 →「內容」（Properties）→「已安裝的檔案」（Installed Files）→「驗證遊戲檔案完整性」（Verify integrity of game files），缺的、壞的檔案會補回來",
                                     "This is a Steam game: in your Steam Library, right-click the game → Properties → Installed Files → Verify integrity of game files to restore missing or damaged files")),
            // https://www.epicgames.com/help/technical-support-c90/general-support-c91/how-do-i-verify-game-files-in-the-epic-games-launcher-a3638
            "epic" => extra.push(L!("這是 Epic 的遊戲：在 Epic Games 啟動器的遊戲庫，按遊戲旁的「⋯」→「管理」（Manage）→「驗證」（Verify）",
                                    "This is an Epic game: in the Epic Games Launcher Library, click the three dots next to the game → Manage → Verify")),
            _ => {}
        }
        if h.status == "missing" && !system_part {
            extra.push(L!("也看一下「Windows 安全性」的「保護歷程記錄」，是不是被防毒軟體隔離了", "Also check Protection history in Windows Security in case antivirus quarantined it"));
        }
        extra.push(L!("不要到「DLL 下載網站」抓單一檔案：版本、位元常常不對，還可能夾帶惡意程式",
                      "Don't download a single DLL from a \"DLL download\" website: the version or bitness is often wrong, and it may carry malware"));
        h.extra = extra.join(if is_zh() { "；" } else { ". " });
    }

    // 問題清單：位元不合、檔案損毀（0xc000007b）→ 找不到（「找不到 xxx.dll」）→ 讀不到；延遲載入的另列
    for h in rep.hits.iter_mut() {
        let at = if h.place.is_empty() { String::new() } else { L!("（在{}：{}）", " (in {}: {})", place_name(h.place), h.path) };
        let fix_bad = if in_windows(h.place) {
            L!("是 Windows 本身的檔案就用系統管理員命令提示字元跑 sfc /scannow（不行再跑 DISM /Online /Cleanup-Image /RestoreHealth）；是某個軟體放進去的就重裝那個軟體",
               "If it's a Windows file, run sfc /scannow in an administrator Command Prompt (then DISM /Online /Cleanup-Image /RestoreHealth if needed); if some software put it there, reinstall that software")
        } else {
            L!("重新安裝那個軟體", "Reinstall that software")
        };
        let (code, text) = match h.status {
            "wrong_arch" => ("DLL_WRONG_ARCH", L!("{}{} 是 {}，但程式是 {}：Windows 會跳 0xc000007b、程式開不起來。{}（{} 需要它）",
                                                  "{}{} is {}, but the program is {}: Windows shows 0xc000007b and the program won't start. {} (needed by {})",
                                                  h.name, at, arch_name(h.machine), arch_name(m), h.note, h.by)),
            "bad_file" => ("DLL_BAD_FILE", L!("{} 檔案損毀或不是 DLL{}：{}。常見是下載不完整、被防毒軟體清掉一半；會跳 0xc000007b 或「不是有效的應用程式」。{}（{} 需要它）",
                                              "{} is damaged or not a DLL{}: {}. Often an incomplete download or half-removed by antivirus; Windows shows 0xc000007b or \"not a valid application\". {} (needed by {})",
                                              h.name, at, h.note, fix_bad, h.by)),
            "missing" => ("DLL_MISSING", L!("找不到 {}（{} 需要它）：開程式會跳「找不到 {}」或 0xc0000135。{}",
                                            "{} not found (needed by {}): the program shows \"{} was not found\" or 0xc0000135. {}",
                                            h.name, h.by, h.name,
                                            if !h.note.is_empty() { h.note.clone() } else if h.extra.is_empty() { L!("重新安裝那個軟體", "Reinstall that software") } else { String::new() })),
            "unreadable" => ("DLL_UNREADABLE", L!("{} 無法讀取{}：{}。多半是權限不夠或被防毒軟體鎖住，不代表檔案損毀；無法確認它的位元數（{} 需要它）",
                                                  "Can't read {}{}: {}. Usually missing permission or locked by antivirus, not necessarily broken; its bitness couldn't be checked (needed by {})",
                                                  h.name, at, h.note, h.by)),
            _ => continue,
        };
        // 多給的說明放最後（「檔案損毀」那句才不會把補法夾在中間）
        let sep = if text.ends_with('。') || text.ends_with(". ") { "" } else if is_zh() { "；" } else { ". " };
        let text = if h.extra.is_empty() { text } else { format!("{}{sep}{}", text.trim_end(), h.extra) };
        h.fix = text.clone();
        let item = (code.to_string(), text);
        if h.delay { rep.minor.push(item) } else { rep.problems.push(item) }
    }
    rep.problems.sort_by_key(|(c, _)| match c.as_str() {
        c if c.starts_with("PROGRAM") => 0,
        "DLL_MISSING" => 2,
        "DLL_UNREADABLE" => 3,
        _ => 1,
    });
    rep
}

// ---------------------------------------------------------------- 輸出

impl Report {
    /// 程式的位元數（.NET AnyCPU 檔頭寫 x86，但 64 位元 Windows 上跑 64 位元）
    pub fn arch(&self) -> String {
        if self.anycpu {
            L!("AnyCPU（.NET：64 位元 Windows 上跑 64 位元，有勾「偏好 32 位元」才跑 32 位元）", "AnyCPU (.NET: runs as 64-bit on 64-bit Windows unless \"Prefer 32-bit\" is set)")
        } else {
            arch_name(self.machine)
        }
    }

    /// 讀得到程式、但看不到它要哪些 DLL（加殼、.NET）：這種不能說成「沒問題」
    pub fn imports_empty(&self) -> bool {
        self.machine != 0 && self.exe_err.is_empty() && self.hits.is_empty() && self.problems.is_empty()
    }

    pub fn not_checked(&self) -> Vec<String> {
        let mut v = vec![
            L!("程式執行中才載入的 DLL（外掛、遊戲反作弊、設定檔指定的元件）看不到：這個檢查只讀程式「宣告」要用的",
               "DLLs loaded while the program runs (plug-ins, anti-cheat, components named in config files) aren't seen: this check only reads what the program declares"),
            L!("程式要用的函式在 DLL 裡有沒有（DLL 版本太舊時會跳「找不到程序進入點」、0xc0000139）沒有檢查：DLL 都找得到也可能是這個",
               "Whether each DLL actually has the functions the program needs (\"procedure entry point not found\", 0xc0000139, when a DLL is too old) isn't checked"),
            L!("side-by-side 組件（VC++ 2005／2008 執行庫）只認名字，不檢查有沒有裝對版本", "Side-by-side assemblies (Visual C++ 2005/2008 runtimes) are only recognized by name; installed versions aren't checked"),
            L!("目前資料夾（從捷徑開時的「開始位置」）沒有算進去；一般跟程式資料夾一樣", "The current folder (a shortcut's \"Start in\") isn't searched; it is usually the program folder anyway"),
        ];
        if self.dotnet {
            v.push(L!(".NET 程式：只看得到它要 .NET 執行環境，用到的 .NET 元件、要哪一版 .NET 不在這裡檢查；AnyCPU 的程式這裡照 32 位元找 DLL",
                      ".NET program: only its need for the .NET runtime is visible; .NET libraries and the required .NET version aren't checked; AnyCPU programs are checked as 32-bit here"));
        }
        if !self.live {
            v.push(L!("離線檢查（對照的不是正在執行的 Windows）：讀不到那個 Windows 的 KnownDLLs 和 PATH 設定，可能多報（程式資料夾裡跟系統同名的 DLL，Windows 其實會用系統那份）或少報（裝在 PATH 裡的元件）",
                      "Offline check (not the running Windows): its KnownDLLs and PATH can't be read, so results may over-report (DLLs in the program folder that Windows would replace with the system copy) or under-report (components installed in PATH)"));
        }
        if self.truncated {
            v.push(L!("DLL 太多（超過 {} 個），後面的沒檢查", "Too many DLLs (over {}); the rest weren't checked", MAX_DLLS));
        }
        v
    }

    pub fn json(&self) -> Value {
        json!({
            "schema": SCHEMA,
            "tool": { "name": "dll-match", "version": env!("CARGO_PKG_VERSION") },
            "lang": if is_zh() { "zh" } else { "en" },
            "time": self.time,
            "mode": if self.live { "live" } else { "offline" },
            "windows": { "dir": self.win.display().to_string(), "is64": self.os64, "arm64": self.os_arm64,
                         "known_dlls": self.known_n, "path_dirs": self.path_n },
            "program": { "path": self.exe.display().to_string(), "machine": format!("0x{:04x}", self.machine),
                         "machine_text": self.arch(), "dotnet": self.dotnet, "anycpu": self.anycpu, "error": self.exe_err,
                         "company": self.company, "product": self.product, "store": self.store, "imports_empty": self.imports_empty() },
            "problems": self.problems.iter().map(|(c, t)| json!({ "code": c, "text": t })).collect::<Vec<_>>(),
            "minor": self.minor.iter().map(|(c, t)| json!({ "code": c, "text": t })).collect::<Vec<_>>(),
            "dlls": self.hits.iter().map(|h| json!({
                "name": h.name, "by": h.by, "delay": h.delay, "status": h.status, "path": h.path,
                "place": h.place, "machine": if h.machine == 0 { Value::Null } else { json!(format!("0x{:04x}", h.machine)) },
                "machine_text": if h.machine == 0 { Value::Null } else { json!(arch_name(h.machine)) }, "note": h.note,
                "company": h.company, "product": h.product, "extra": h.extra,
            })).collect::<Vec<_>>(),
            "truncated": self.truncated,
            "not_checked": self.not_checked(),
        })
    }

    /// 畫面上那一段：結論＋問題清單
    pub fn summary(&self) -> String {
        let os = if self.os_arm64 { L!("ARM 版", "ARM") } else if self.os64 { L!("64 位元", "64-bit") } else { L!("32 位元", "32-bit") };
        let mut l = vec![L!("程式：{}（{}）", "Program: {} ({})", self.exe.display(), self.arch()),
                         L!("對照的 Windows：{}（{}）", "Windows checked against: {} ({})", self.win.display(), os)];
        l.push(String::new());
        if self.problems.is_empty() && self.imports_empty() {
            l.push(if self.dotnet {
                L!("無法檢查：這是 .NET 程式，而且看不到它需要哪些 DLL；要裝它需要的 .NET 執行環境，用到的 .NET 元件這裡查不到。",
                   "Not checked: this is a .NET program and it doesn't show which DLLs it needs; it needs the right .NET runtime, and its .NET libraries can't be checked here.")
            } else {
                L!("無法檢查：看不到這支程式需要哪些 DLL（匯入表是空的：加殼保護，例如反作弊程式；或只放資源的 DLL）。",
                   "Not checked: this program doesn't show which DLLs it needs (its import table is empty: it's packed, such as anti-cheat software, or a resource-only DLL).")
            });
        } else if self.problems.is_empty() {
            l.push(L!("沒找到缺檔或位元不合的 DLL。", "No missing or mismatched DLLs found."));
            l.push(L!("（不代表一定沒問題：程式執行中才載入的元件、DLL 版本太舊（找不到程序進入點）看不到，請一起看事件紀錄）",
                      "(That doesn't guarantee the program is fine: components loaded at run time and DLLs that are too old (entry point not found) aren't visible here. Check the Windows event log too.)"));
        } else {
            l.push(L!("找到 {} 個問題：", "Found {} problem(s):", self.problems.len()));
            for (i, (_, t)) in self.problems.iter().enumerate() {
                l.push(format!("{}. {t}", i + 1));
            }
        }
        if !self.minor.is_empty() {
            l.push(String::new());
            l.push(L!("次要（延遲載入，用到那個功能才會出錯，程式本身多半開得起來）{} 個：",
                      "Minor ({}): delay-loaded, only fails when that feature is used; the program itself usually starts:", self.minor.len()));
            for (_, t) in &self.minor {
                l.push(format!("・{t}"));
            }
        }
        l.join("\n")
    }

    /// 文字報告（UTF-8 加 BOM、CRLF：舊記事本、PE 的記事本才認得）
    pub fn text(&self) -> String {
        let mut l = vec![L!("對號 Dll-match v{}（程式打不開檢查）　{}", "對號 Dll-match v{} (why won't this program start)  {}", env!("CARGO_PKG_VERSION"), self.time),
                         if self.live { L!("模式：檢查正在執行的這個 Windows", "Mode: checking the running Windows") }
                         else { L!("模式：離線，檢查硬碟上的 Windows", "Mode: offline, checking a Windows on disk") }];
        l.push(self.summary());
        let ok = self.hits.iter().filter(|h| h.status == "ok").count();
        let api = self.hits.iter().filter(|h| h.status == "api_set").count();
        l.push(String::new());
        l.push(L!("--- 全部 DLL（{} 個；正常 {} 個，另有系統虛擬 DLL {} 個沒列）---",
                  "--- All DLLs ({}; {} OK, {} virtual system DLLs not listed) ---", self.hits.len(), ok, api));
        for h in self.hits.iter().filter(|h| h.status != "api_set") {
            let tag = match h.status {
                "ok" => L!("[正常]", "[OK]"),
                "missing" => L!("[找不到]", "[MISSING]"),
                "wrong_arch" => L!("[位元不合]", "[WRONG BITNESS]"),
                "bad_file" => L!("[檔案損毀]", "[DAMAGED]"),
                "unreadable" => L!("[無法讀取]", "[UNREADABLE]"),
                "sxs" => "[WinSxS]".into(),
                _ => "[?]".into(),
            };
            let mut s = L!("{} {}　← {}{}", "{} {}  <- {}{}", tag, h.name, h.by, if h.delay { L!("（延遲載入）", " (delay-loaded)") } else { String::new() });
            if !h.path.is_empty() {
                s += &L!("　{}（{}，{}）", "  {} (in {}, {})", h.path, place_name(h.place), arch_name(h.machine));
            }
            if h.status != "ok" && !h.note.is_empty() {
                s += &format!("  {}", h.note);
            }
            l.push(s);
        }
        l.push(String::new());
        l.push(L!("--- 未檢查的項目 ---", "--- Not checked ---"));
        l.extend(self.not_checked().into_iter().map(|x| format!("・{x}")));
        l.push(String::new());
        l.push(L!("--- 常見錯誤碼 ---", "--- Common error codes ---"));
        l.push(L!("・0xc000007b：程式和它要用的某個 DLL 一個是 32 位元、一個是 64 位元，或那個 DLL 檔案損毀",
                  "・0xc000007b: the program and one of its DLLs differ in bitness (32 vs 64), or that DLL is damaged"));
        l.push(L!("・「找不到 xxx.dll」、0xc0000135：缺 DLL", "・\"xxx.dll was not found\", 0xc0000135: a DLL is missing"));
        l.push(L!("・「找不到程序進入點」、0xc0000139：DLL 找得到但版本太舊（常見是 VC++ 執行庫或 Windows 沒更新），這個檢查看不出來，重裝對應的執行庫或更新 Windows",
                  "・\"procedure entry point not found\", 0xc0000139: the DLL exists but is too old (often a Visual C++ runtime or an out-of-date Windows); not detected here — reinstall the runtime or update Windows"));
        l.push(L!("・0xc0000142（DLL 初始化失敗）、0xc0000005（記憶體存取錯誤）這類不是缺檔，這個檢查看不出來，要看事件紀錄",
                  "・0xc0000142 (DLL initialization failed), 0xc0000005 (access violation) and similar aren't missing files; not detected here — check the Windows event log"));
        format!("\u{feff}{}\r\n", l.join("\r\n").replace("\r\n", "\n").replace('\n', "\r\n"))
    }
}

/// 結果檔的主檔名：<前綴>_<程式檔名>（前綴中文版「對號」、英文版「dll-match」）
pub fn result_name(rep: &Report) -> String {
    let stem: String = rep.exe.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
        .chars().map(|c| if c.is_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
    let stem = if stem.is_empty() { "program".to_string() } else { stem };
    format!("{}_{stem}", if is_zh() { "對號" } else { "dll-match" })
}

/// 「儲存結果…」：文字檔存到使用者選的路徑，JSON 放旁邊同名（使用者在存檔對話框確認過才會蓋掉）
pub fn save_as(rep: &Report, txt: &Path) -> Result<PathBuf, String> {
    let body = serde_json::to_string_pretty(&rep.json()).map_err(|e| e.to_string())?;
    let js = txt.with_extension("json");
    fs::write(txt, rep.text()).map_err(|e| L!("無法寫入 {}：{}", "can't write {}: {}", txt.display(), e))?;
    fs::write(&js, body).map_err(|e| L!("無法寫入 {}：{}", "can't write {}: {}", js.display(), e))?;
    Ok(txt.to_path_buf())
}

/// 存檔對話框（預設檔名、要存幾份；好幾份時存在選的資料夾）
pub fn ask_save(owner: isize, name: &str, many: usize) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    for (i, c) in format!("{name}.txt").encode_utf16().take(1000).enumerate() {
        buf[i] = c;
    }
    let filter: Vec<u16> = if is_zh() { "文字檔（*.txt，同資料夾另存一份同名的 .json）\0*.txt\0\0" } else { "Text file (*.txt; a .json with the same name is saved next to it)\0*.txt\0\0" }
        .encode_utf16().collect();
    let title = w(&if many > 1 {
        L!("儲存結果（{} 份都會存在選的資料夾）", "Save results ({} reports go into the chosen folder)", many)
    } else {
        L!("儲存結果", "Save results")
    });
    let ext = w("txt");
    let mut o: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    o.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    o.hwndOwner = owner as HWND;
    o.lpstrFilter = filter.as_ptr();
    o.lpstrFile = buf.as_mut_ptr();
    o.nMaxFile = buf.len() as u32;
    o.lpstrTitle = title.as_ptr();
    o.lpstrDefExt = ext.as_ptr();
    o.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_EXPLORER | OFN_NOCHANGEDIR;
    if unsafe { GetSaveFileNameW(&mut o) } == 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    (n > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// 存成 <結果檔主檔名>.json、.txt；同名已有就加 -2、-3，只建新檔、不會蓋掉。回傳文字檔路徑
pub fn save(rep: &Report, dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| L!("無法建立資料夾 {}：{}", "can't create folder {}: {}", dir.display(), e))?;
    let base = result_name(rep);
    let body = serde_json::to_string_pretty(&rep.json()).map_err(|e| e.to_string())?;
    let new_file = |p: &Path| fs::OpenOptions::new().write(true).create_new(true).open(p); // 只建新檔：已經有就失敗，不會蓋掉
    let cant = |p: &Path, e: std::io::Error| L!("無法寫入 {}：{}", "can't write {}: {}", p.display(), e);
    for k in 1..100 {
        let name = if k == 1 { base.clone() } else { format!("{base}-{k}") };
        let (js, tx) = (dir.join(format!("{name}.json")), dir.join(format!("{name}.txt")));
        if tx.exists() {
            continue;
        }
        let mut f = match new_file(&js) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(cant(&js, e)),
        };
        f.write_all(body.as_bytes()).map_err(|e| cant(&js, e))?;
        let mut g = new_file(&tx).map_err(|e| cant(&tx, e))?;
        g.write_all(rep.text().as_bytes()).map_err(|e| cant(&tx, e))?;
        return Ok(tx);
    }
    Err(L!("同名的結果太多了", "too many results with the same name"))
}

pub fn volume_root(p: &Path) -> Option<PathBuf> {
    let mut b = [0u16; 300];
    (unsafe { GetVolumePathNameW(w(&p.to_string_lossy()).as_ptr(), b.as_mut_ptr(), 300) } != 0)
        .then(|| PathBuf::from(String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(0)])))
}

/// 磁碟（D:\）或 Windows 資料夾（D:\Windows）→ Windows 資料夾
pub fn as_win(p: &Path) -> Option<PathBuf> {
    if p.join("System32").is_dir() {
        Some(p.to_path_buf())
    } else if p.join("Windows").join("System32").is_dir() {
        Some(p.join("Windows"))
    } else {
        None
    }
}

/// 命令列 --windows 的值：「D:」補成「D:\」（只寫 D: 是 D 槽的「目前資料夾」，不是根目錄，微軟「Naming Files」文件），
/// 再轉成完整路徑。要在程式一開始就轉：選檔對話框會改掉目前資料夾
pub fn fix_drive(s: &str) -> String {
    let s = if s.len() == 2 && s.ends_with(':') { format!(r"{s}\") } else { s.to_string() };
    std::path::absolute(&s).map(|p| p.display().to_string()).unwrap_or(s)
}

/// 正在執行的 Windows 資料夾
pub fn running_windows() -> PathBuf {
    PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
}

/// 在 WinPE 裡：正在執行的不是要檢查的那個 Windows。兩個特徵擇一：MiniNT 機碼（官方 WinPE）、系統在 X:（有些第三方 PE 拿掉了機碼）
pub fn in_pe() -> bool {
    let mut k: HKEY = null_mut();
    let mini_nt = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, w(r"SYSTEM\CurrentControlSet\Control\MiniNT").as_ptr(), 0, KEY_READ, &mut k) } == 0;
    if mini_nt {
        unsafe { RegCloseKey(k) };
    }
    mini_nt || running_windows().to_string_lossy().to_uppercase().starts_with("X:")
}

/// 決定要對照哪個 Windows（開源版用）。spec＝命令列 --windows。
/// 平常：正在執行的這個。WinPE 裡：程式所在的那個磁碟有 Windows 就用它，沒有就請使用者用 --windows 指定
pub fn pick_windows(exe: &Path, spec: Option<&str>) -> Result<(PathBuf, bool), String> {
    let running = running_windows();
    if let Some(s) = spec {
        let p = PathBuf::from(fix_drive(s));
        let win = as_win(&p).ok_or_else(|| L!(r"{} 底下找不到 Windows\System32", r"no Windows\System32 under {}", s))?;
        let live = !in_pe() && eq_path(&win, &running);
        return Ok((win, live));
    }
    if !in_pe() {
        return Ok((running, true));
    }
    volume_root(exe).and_then(|r| as_win(&r)).map(|w| (w, false)).ok_or_else(|| {
        L!("在 WinPE 裡：程式所在的磁碟沒有 Windows，請用命令列 --windows 磁碟代號 指定要對照的 Windows",
           "In WinPE: the program's drive has no Windows; use --windows <drive> on the command line to choose one")
    })
}

/// 讓使用者選一支程式（.exe、.dll）；取消回 None。選捷徑會自動換成它指向的程式（有設篩選條件、沒設 OFN_NODEREFERENCELINKS）。
/// 不寫進「最近開啟的檔案」（少留一點痕跡；對話框自己記的瀏覽位置擋不掉）
pub fn ask_program(owner: isize, init_dir: &str) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let filter: Vec<u16> = if is_zh() { "程式（*.exe、*.dll）\0*.exe;*.dll\0所有檔案\0*.*\0\0" } else { "Programs (*.exe, *.dll)\0*.exe;*.dll\0All files\0*.*\0\0" }
        .encode_utf16().collect();
    let (title, init) = (w(&L!("選擇打不開的那支程式", "Choose the program that won't start")), w(init_dir));
    let mut o: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    o.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    o.hwndOwner = owner as HWND;
    o.lpstrFilter = filter.as_ptr();
    o.lpstrFile = buf.as_mut_ptr();
    o.nMaxFile = buf.len() as u32;
    o.lpstrInitialDir = if init_dir.is_empty() { null() } else { init.as_ptr() };
    o.lpstrTitle = title.as_ptr();
    o.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_DONTADDTORECENT;
    if unsafe { GetOpenFileNameW(&mut o) } == 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    (n > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 做一個最小的 PE：一個區段（記憶體 0x1000、檔案 0x200 起），匯入表在 0x1000、延遲載入表在 0x1400、名稱從 0x1800 放
    fn fake_pe(machine: u16, pe32p: bool, imports: &[&str], delay: &[&str]) -> Vec<u8> {
        let mut b = vec![0u8; 0x1200];
        b[0..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        b[0x40..0x44].copy_from_slice(b"PE\0\0");
        let opt_size: u16 = if pe32p { 240 } else { 224 };
        b[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
        b[0x46..0x48].copy_from_slice(&1u16.to_le_bytes());
        b[0x54..0x56].copy_from_slice(&opt_size.to_le_bytes());
        let o = 0x58;
        b[o..o + 2].copy_from_slice(&(if pe32p { 0x20bu16 } else { 0x10b }).to_le_bytes());
        b[o + 60..o + 64].copy_from_slice(&0x200u32.to_le_bytes()); // SizeOfHeaders
        let dirs = o + if pe32p { 112 } else { 96 };
        b[dirs - 4..dirs].copy_from_slice(&16u32.to_le_bytes());
        b[dirs + 8..dirs + 12].copy_from_slice(&0x1000u32.to_le_bytes()); // 匯入表
        if !delay.is_empty() {
            b[dirs + 13 * 8..dirs + 13 * 8 + 4].copy_from_slice(&0x1400u32.to_le_bytes());
        }
        let s = o + opt_size as usize;
        b[s..s + 6].copy_from_slice(b".idata");
        for (k, v) in [(8, 0x1000u32), (12, 0x1000), (16, 0x1000), (20, 0x200)] {
            b[s + k..s + k + 4].copy_from_slice(&v.to_le_bytes());
        }
        let rva_off = |rva: usize| rva - 0x1000 + 0x200;
        let mut name_at = 0x1800;
        let mut put_name = |b: &mut Vec<u8>, n: &str| -> u32 {
            let at = name_at;
            b[rva_off(at)..rva_off(at) + n.len()].copy_from_slice(n.as_bytes());
            name_at += n.len() + 1;
            at as u32
        };
        for (i, n) in imports.iter().enumerate() {
            let d = rva_off(0x1000 + i * 20);
            let r = put_name(&mut b, n);
            b[d + 12..d + 16].copy_from_slice(&r.to_le_bytes());
            b[d + 16..d + 20].copy_from_slice(&0x1f00u32.to_le_bytes());
        }
        for (i, n) in delay.iter().enumerate() {
            let d = rva_off(0x1400 + i * 32);
            let r = put_name(&mut b, n);
            b[d..d + 4].copy_from_slice(&1u32.to_le_bytes());
            b[d + 4..d + 8].copy_from_slice(&r.to_le_bytes());
        }
        b
    }

    /// 測試暫存放在專案的 target 底下（不放系統碟的暫存資料夾）
    fn tmp(tag: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("target").join("test-tmp").join(format!("dllmatch_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reads_imports_and_delay() {
        let d = tmp("read");
        let p = d.join("a.exe");
        fs::write(&p, fake_pe(X86, false, &["KERNEL32.dll", "d3dx9_43.dll", "kernel32.DLL"], &["xinput1_3.dll"])).unwrap();
        let i = read_pe(&p).unwrap();
        assert_eq!(i.machine, X86);
        assert_eq!(i.imports, ["KERNEL32.dll", "d3dx9_43.dll"], "大小寫不同算同一個");
        assert_eq!(i.delay, ["xinput1_3.dll"]);
        assert!(i.warn.is_empty() && !i.dotnet);
        fs::write(&p, fake_pe(X64, true, &["a.dll"], &[])).unwrap();
        assert_eq!(read_pe(&p).unwrap().machine, X64);
        fs::write(&p, b"not a program").unwrap();
        assert!(read_pe(&p).is_err());
        let mut cut = fake_pe(X86, false, &["a.dll"], &[]);
        cut.truncate(0x150); // 區段表後面斷掉
        fs::write(&p, cut).unwrap();
        assert!(read_pe(&p).is_err(), "標頭斷掉要說檔案損毀");
        let _ = fs::remove_dir_all(&d);
    }

    /// 0xc000007b 那種：32 位元遊戲的資料夾放了一份 64 位元的 DLL，系統資料夾有對的
    #[test]
    fn finds_wrong_arch_missing_and_follows_app_dlls() {
        let d = tmp("walk");
        let win = d.join("Windows");
        for (dir, m) in [("System32", X64), ("SysWOW64", X86)] {
            fs::create_dir_all(win.join(dir)).unwrap();
            for n in ["kernel32.dll", "d3d9.dll", "a.dll"] {
                fs::write(win.join(dir).join(n), fake_pe(m, m == X64, &[], &[])).unwrap();
            }
        }
        let app = d.join("game");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("a.dll"), fake_pe(X64, true, &[], &[])).unwrap(); // 位元不合
        fs::write(app.join("own.dll"), fake_pe(X86, false, &["deep.dll", "kernel32.dll"], &[])).unwrap(); // 自帶的，往下追
        fs::write(app.join("broken.dll"), b"MZ broken").unwrap();
        let exe = app.join("game.exe");
        fs::write(&exe, fake_pe(X86, false, &["kernel32.dll", "a.dll", "own.dll", "d3dx9_43.dll", "api-ms-win-core-file-l1-1-0.dll",
                                              "msvcr90.dll", "broken.dll", "d3d9.dll"], &["optional.dll"])).unwrap();
        let rep = check(&exe, &Ctx::new(&win, false));
        let st = |n: &str| rep.hits.iter().find(|h| h.name.eq_ignore_ascii_case(n)).map(|h| h.status).unwrap_or("沒列");
        assert_eq!(st("kernel32.dll"), "ok");
        assert_eq!(st("d3d9.dll"), "ok");
        assert_eq!(st("a.dll"), "wrong_arch");
        assert_eq!(st("deep.dll"), "missing", "程式自帶的 DLL 要往下追");
        assert_eq!(st("d3dx9_43.dll"), "missing");
        assert_eq!(st("api-ms-win-core-file-l1-1-0.dll"), "api_set");
        assert_eq!(st("msvcr90.dll"), "sxs");
        assert_eq!(st("broken.dll"), "bad_file");
        assert_eq!(st("optional.dll"), "missing");
        let a = rep.hits.iter().find(|h| h.name == "a.dll").unwrap();
        assert!(a.note.contains("SysWOW64"), "系統資料夾有對的版本要講：{}", a.note);
        assert_eq!(rep.hits.iter().find(|h| h.name == "kernel32.dll").unwrap().place, "system");
        assert!(rep.hits.iter().find(|h| h.name == "kernel32.dll").unwrap().path.contains("SysWOW64"), "32 位元程式用 SysWOW64");
        assert_eq!(rep.hits.iter().find(|h| h.name == "deep.dll").unwrap().by, "own.dll");
        let codes: Vec<&str> = rep.problems.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(codes, ["DLL_WRONG_ARCH", "DLL_BAD_FILE", "DLL_MISSING", "DLL_MISSING"], "位元不合、壞檔排前面");
        assert!(rep.problems.iter().any(|(_, t)| t.contains("directx_Jun2010_redist")), "DirectX 舊元件要給補法");
        assert_eq!(rep.minor.len(), 1, "延遲載入的另列");
        assert!(rep.text().starts_with('\u{feff}') && rep.text().contains("[位元不合] a.dll"));
        assert_eq!(rep.json()["schema"], SCHEMA);
        // 存兩次：第二次不蓋掉第一次
        let out = d.join("out");
        let t1 = save(&rep, &out).unwrap();
        let t2 = save(&rep, &out).unwrap();
        assert_ne!(t1, t2);
        assert!(out.join("對號_game.json").is_file() && out.join("對號_game-2.json").is_file());
        let _ = fs::remove_dir_all(&d);
    }

    /// 延遲載入 B、一般匯入 A，A 又一般匯入 B、B 要 C：C 不見了程式一定開不起來，不能列成「次要」
    #[test]
    fn delay_reached_normally_is_not_minor() {
        let d = tmp("delay");
        let win = d.join("Windows");
        fs::create_dir_all(win.join("System32")).unwrap();
        fs::create_dir_all(win.join("SysWOW64")).unwrap(); // 64 位元 Windows
        let app = d.join("app");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("a.dll"), fake_pe(X64, true, &["b.dll"], &[])).unwrap();
        fs::write(app.join("b.dll"), fake_pe(X64, true, &["c.dll"], &[])).unwrap();
        let exe = app.join("x.exe");
        fs::write(&exe, fake_pe(X64, true, &["a.dll"], &["b.dll"])).unwrap();
        let rep = check(&exe, &Ctx::new(&win, false));
        assert!(rep.os64, "假 Windows 要算 64 位元");
        assert!(rep.problems.iter().any(|(c, t)| c == "DLL_MISSING" && t.contains("c.dll")), "{:?}", rep.problems);
        assert!(rep.minor.is_empty(), "{:?}", rep.minor);
        assert!(!rep.hits.iter().find(|h| h.name == "b.dll").unwrap().delay);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn version_info_reads_company() {
        let k = running_windows().join("System32").join("kernel32.dll");
        let v = version_info(&k).expect("kernel32 要讀得到版本資訊");
        assert!(v.microsoft(), "{v:?}");
        assert!(!v.who().is_empty());
        let d = tmp("ver");
        let p = d.join("a.dll");
        fs::write(&p, fake_pe(X64, true, &[], &[])).unwrap();
        assert!(version_info(&p).is_none(), "沒有資源就是 None");
        let _ = fs::remove_dir_all(&d);
    }

    /// 不是微軟的 DLL：Steam 遊戲要給驗證步驟、公用元件要給補法、一律提醒別去 DLL 下載網站
    #[test]
    fn non_microsoft_dll_advice() {
        let d = tmp("steam");
        let win = d.join("Windows");
        fs::create_dir_all(win.join("System32")).unwrap();
        fs::create_dir_all(win.join("SysWOW64")).unwrap();
        let game = d.join("SteamLibrary").join("steamapps").join("common").join("Game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("own.dll"), fake_pe(X64, true, &["deep.dll"], &[])).unwrap();
        let exe = game.join("game.exe");
        fs::write(&exe, fake_pe(X64, true, &["steam_api64.dll", "PhysXLoader64.dll", "own.dll", "msvcp140.dll"], &[])).unwrap();
        let rep = check(&exe, &Ctx::new(&win, false));
        assert_eq!(rep.store, "steam");
        let fix = |n: &str| rep.hits.iter().find(|h| h.name == n).map(|h| h.fix.clone()).unwrap_or_default();
        assert!(fix("steam_api64.dll").contains("驗證遊戲檔案完整性") && fix("steam_api64.dll").contains("DLL 下載網站"), "{}", fix("steam_api64.dll"));
        assert!(fix("PhysXLoader64.dll").contains("PhysX System Software"), "{}", fix("PhysXLoader64.dll"));
        assert!(fix("deep.dll").contains("own.dll"), "往下追到的要寫誰要用：{}", fix("deep.dll"));
        assert!(!fix("msvcp140.dll").contains("DLL 下載網站") && fix("msvcp140.dll").contains("vc_redist"), "微軟的照舊：{}", fix("msvcp140.dll"));
        let kids: Vec<&str> = rep.children[&"game.exe".to_string()].iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(kids, ["steam_api64.dll", "PhysXLoader64.dll", "own.dll", "msvcp140.dll"]);
        assert_eq!(rep.children["own.dll"], [("deep.dll".to_string(), false)], "往下追的 DLL 也記它要誰");
        assert_eq!(rep.json()["program"]["store"], "steam");
        assert_eq!(store_of(Path::new(r"C:\Program Files\Epic Games\Foo\foo.exe")), "epic");
        assert_eq!(store_of(Path::new(r"C:\Program Files\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe")), "", "啟動器本身不算");
        assert_eq!(store_of(Path::new("D:/SteamLibrary/steamapps/common/x/x.exe")), "steam", "斜線路徑也認得");
        assert!(!fix("PhysXLoader64.dll").contains("驗證遊戲檔案完整性"), "驅動、系統元件不叫人驗證遊戲：{}", fix("PhysXLoader64.dll"));
        assert_eq!(store_of(Path::new(r"D:\Games\foo.exe")), "");
        let _ = fs::remove_dir_all(&d);
    }

    /// 匯入表是空的（加殼、.NET）：不能說成「沒問題」
    #[test]
    fn empty_imports_is_not_ok() {
        let d = tmp("empty");
        let win = d.join("Windows");
        fs::create_dir_all(win.join("System32")).unwrap();
        fs::create_dir_all(win.join("SysWOW64")).unwrap();
        let exe = d.join("packed.exe");
        fs::write(&exe, fake_pe(X64, true, &[], &[])).unwrap();
        let rep = check(&exe, &Ctx::new(&win, false));
        assert!(rep.imports_empty() && rep.summary().contains("無法檢查"), "{}", rep.summary());
        assert_eq!(rep.json()["program"]["imports_empty"], true);
        assert!(hint("mfplat.dll", X64).unwrap().contains("Media Feature Pack"));
        assert!(hint("d3d12.dll", X64).unwrap().contains("Windows 10"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn local_time_format() {
        let t = now_local();
        assert_eq!(t.len(), 19, "{t}");
        assert_eq!((&t[4..5], &t[10..11], &t[13..14]), ("-", " ", ":"));
    }

    #[test]
    fn small_rules() {
        assert!(vc_debug("msvcp140d.dll") && vc_debug("ucrtbased.dll") && vc_debug("msvcr90d.dll"));
        assert!(!vc_debug("msvcrt.dll") && !vc_debug("msvcp140.dll") && !vc_debug("msvcp140_codecvt_ids.dll"));
        assert!(hint("msvcr90d.dll", X86).unwrap().contains("除錯版"));
        assert!(hint("api-ms-win-crt-runtime-l1-1-0.dll", X64).unwrap().contains("KB2999226"));
        assert!(api_set("api-win-core-x.dll") && api_set("ext-ms-win-y.dll") && !api_set("apix.dll"));
        assert_eq!(fix_drive("Q:"), r"Q:\", "只寫 D: 要補成根目錄");
        let d = tmp("redir");
        let win = d.join("Windows");
        fs::create_dir_all(win.join("SysWOW64")).unwrap();
        let ctx = Ctx::new(&win, false);
        assert_eq!(ctx.redirect(&win.join("System32").join("Wbem"), X86), win.join("SysWOW64").join("wbem"), "子資料夾也要轉");
        assert_eq!(ctx.redirect(&win.join("System32").join("spool"), X86), win.join("System32").join("spool"), "例外的不轉");
        assert_eq!(ctx.redirect(&win.join("System32"), X64), win.join("System32"), "64 位元程式不轉");
        let lnk = d.join("遊戲.lnk");
        fs::write(&lnk, b"L\0\0\0").unwrap();
        let rep = check(&lnk, &ctx);
        assert_eq!(rep.problems[0].0, "PROGRAM_SHORTCUT");
        let _ = fs::remove_dir_all(&d);
    }

    /// MCP：舊版（initialize 握手）和新版（每個請求帶 _meta）用戶端都要接得住
    #[test]
    fn mcp_both_eras() {
        use crate::mcp::handle;
        let r = handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}})).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18", "我們也支援的版本要照回");
        assert!(r["result"]["capabilities"]["tools"].is_object());
        assert!(r["result"].get("resultType").is_none(), "舊版不加新欄位");
        let r = handle(&json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2099-01-01"}})).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-11-25", "不認得的版本回我們最新的舊版");
        assert!(handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none(), "通知不回");
        let meta = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}});
        let r = handle(&json!({"jsonrpc":"2.0","id":"d","method":"server/discover","params":{"_meta":meta}})).unwrap();
        assert_eq!(r["result"]["resultType"], "complete");
        assert!(r["result"]["supportedVersions"].as_array().unwrap().contains(&json!("2026-07-28")));
        assert_eq!(r["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "dll-match");
        let bad_ver = json!({"io.modelcontextprotocol/protocolVersion":"1900-01-01","io.modelcontextprotocol/clientCapabilities":{}});
        let r = handle(&json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":{"_meta":bad_ver}})).unwrap();
        assert_eq!(r["error"]["code"], -32022);
        assert_eq!(r["error"]["data"]["requested"], "1900-01-01");
        let r = handle(&json!({"jsonrpc":"2.0","id":4,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}})).unwrap();
        assert_eq!(r["error"]["code"], -32602, "少了 clientCapabilities");
        let r = handle(&json!({"jsonrpc":"2.0","id":5,"method":"tools/list","params":{"_meta":meta}})).unwrap();
        let t = &r["result"]["tools"][0];
        assert_eq!(t["name"], "check_program");
        assert_eq!(t["annotations"]["readOnlyHint"], true);
        assert_eq!(t["inputSchema"]["required"][0], "path");
        let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["check_program", "list_steam_games", "check_steam_game"]);
        let r = handle(&json!({"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"check_steam_game","arguments":{}}})).unwrap();
        assert_eq!(r["result"]["isError"], true, "沒給遊戲名稱是工具錯誤");
        assert_eq!(handle(&json!({"jsonrpc":"2.0","id":6,"method":"nope"})).unwrap()["error"]["code"], -32601);
        let r = handle(&json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"nope","arguments":{}}})).unwrap();
        assert_eq!(r["error"]["code"], -32602);
        assert_eq!(handle(&json!([1, 2])).unwrap()["error"]["code"], -32600);
        assert_eq!(handle(&json!({"jsonrpc":"2.0","id":8,"method":"ping"})).unwrap()["result"], json!({}));
        assert_eq!(handle(&json!({"jsonrpc":"2.0","id":9,"method":"server/discover"})).unwrap()["error"]["code"], -32602, "新版請求一定要帶 _meta 版本");
        let r = handle(&json!({"jsonrpc":"2.0","id":10,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":20260728,"io.modelcontextprotocol/clientCapabilities":{}}}})).unwrap();
        assert_eq!(r["error"]["code"], -32602, "版本不是字串");
        // 訂閱：沒有可以訂的通知，只回確認（notifications 空的），不回應那個請求
        let r = handle(&json!({"jsonrpc":"2.0","id":11,"method":"subscriptions/listen","params":{"_meta":meta,"notifications":{"toolsListChanged":true}}})).unwrap();
        assert_eq!(r["method"], "notifications/subscriptions/acknowledged");
        assert!(r.get("id").is_none() && r.get("result").is_none());
        assert_eq!(r["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"], 11);
        assert_eq!(r["params"]["notifications"], json!({}));
        let r = handle(&json!({"jsonrpc":"2.0","id":12,"method":"subscriptions/listen"})).unwrap();
        assert_eq!(r["error"]["code"], -32601, "舊版沒有這個方法");
    }

    #[test]
    fn mcp_check_program() {
        let d = tmp("mcp");
        let win = d.join("Windows");
        fs::create_dir_all(win.join("System32")).unwrap();
        fs::create_dir_all(win.join("SysWOW64")).unwrap(); // 64 位元 Windows
        fs::write(win.join("System32").join("kernel32.dll"), fake_pe(X64, true, &[], &[])).unwrap();
        let app = d.join("app");
        fs::create_dir_all(&app).unwrap();
        let exe = app.join("x.exe");
        fs::write(&exe, fake_pe(X64, true, &["kernel32.dll", "gone.dll"], &[])).unwrap();
        let call = |args: Value| {
            crate::mcp::handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"check_program","arguments":args}})).unwrap()["result"].clone()
        };
        let r = call(json!({"path": exe.to_str().unwrap(), "windows": win.to_str().unwrap()}));
        assert_eq!(r["isError"], false, "{r}");
        let s = &r["structuredContent"];
        assert_eq!(s["problems"][0]["code"], "DLL_MISSING");
        assert_eq!(s["mode"], "offline");
        assert_eq!(s["dlls"].as_array().unwrap().len(), 1, "正常的不列");
        assert_eq!(s["dlls_not_listed"], 1);
        let text: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(&text, s, "文字區塊是同一份 JSON");
        assert_eq!(call(json!({"path": d.join("沒有這支.exe").to_str().unwrap()}))["isError"], true);
        assert_eq!(call(json!({}))["isError"], true, "沒給 path 是工具錯誤，讓 agent 自己補");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn program_64_on_32_windows() {
        let d = tmp("os32");
        let win = d.join("Windows");
        fs::create_dir_all(win.join("System32")).unwrap(); // 沒有 SysWOW64＝32 位元 Windows
        let exe = d.join("x.exe");
        fs::write(&exe, fake_pe(X64, true, &[], &[])).unwrap();
        let rep = check(&exe, &Ctx::new(&win, false));
        assert!(!rep.os64 && rep.problems.iter().any(|(c, _)| c == "PROGRAM_64_ON_32"));
        assert!(rep.hits.is_empty(), "跑不了的程式不用再列 DLL");
        let _ = fs::remove_dir_all(&d);
    }
}
