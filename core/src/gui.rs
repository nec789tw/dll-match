//! 視窗：上面橫幅和按鈕；左邊哪個檔案需要哪個 DLL 的樹狀、右邊全部 DLL 的清單（有問題的紅色、橘色排最上面）；
//! 下面是點到那一項的說明和補法。開源版、店內版共用這一份，差別由 `Gui` 裡的設定和函式決定。
//! 用 Windows 原生的樹狀（SysTreeView32）和清單（SysListView32）控制項，不加資訊清單（manifest）：WinPE 裡也打得開。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetDoubleClickTime, GetFocus, IsWindowEnabled, SetFocus};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, ShellExecuteW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::{arch_name, ask_program, is_zh, place_name, version_info, w, Hit, Report, VerInfo};

const SS_NOPREFIX: u32 = 0x80; // 靜態文字裡的 & 照原樣顯示（不當成快速鍵底線）
const SS_ENDELLIPSIS: u32 = 0x4000; // 太長的結尾變「…」

/// 兩個版本不一樣的地方
pub struct Gui {
    pub title: String,
    /// 最下面那行一開始寫什麼（結果存到哪）
    pub out_line: String,
    /// 檢查一支程式並存檔：回傳（報告, 存檔那句話, 存檔失敗）；錯誤是給人看的一句話
    pub check: Box<dyn Fn(&Path) -> Result<(Report, String, bool), String> + Send + Sync>,
    /// 「開啟結果資料夾」要開哪裡；還沒有結果回 None
    pub open_dir: Box<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    /// true：查完不自動存，按鈕與選單換成「儲存結果…」（開源版）；false：自動存、按鈕是「開啟結果資料夾」（店內版）
    pub save_as: bool,
    /// true：「連接 AI 助手」可以一鍵接上（開源版）；false：只給手動設定（店內版：在客人電腦上不改任何設定）
    pub ai_connect: bool,
    /// 「關於」的內容；None 就不放這個鈕
    pub about: Option<String>,
    /// 換語言：開一個另一種語言的新視窗，開成功回 true（這個視窗才關掉）；None 就沒有「語言」選單
    pub relaunch: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    /// 背景查好之後更新最下面那行：（文字, 紅字）
    pub ready: Option<Box<dyn FnOnce() -> Option<(String, bool)> + Send>>,
    /// 一開就檢查這支（拖到圖示上、命令列給的）
    pub file: Option<PathBuf>,
}

struct Cfg {
    check: Box<dyn Fn(&Path) -> Result<(Report, String, bool), String> + Send + Sync>,
    open_dir: Box<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    save_as: bool,
    ai_connect: bool,
    about: Option<String>,
    relaunch: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

const ID_PICK: i32 = 101;
const ID_OPEN: i32 = 102;
const ID_ABOUT: i32 = 103;
const ID_ZH: i32 = 104;
const ID_EXIT: i32 = 105;
const ID_EN: i32 = 106;
const ID_STEAM: i32 = 107;
const ID_MCP: i32 = 108;
const ID_SITE: i32 = 109;

/// 元新電腦官網（選單「說明 → 元新電腦官網」開這裡）
pub const SHOP_URL: &str = "https://yuanxintec.com.tw";

/// 「關於」裡的店家資訊，兩版共用。資料照官網 site.ts（店址、電話、營業時間、粉專），改了要兩邊一起改
pub fn shop_info() -> String {
    L!("元新電腦 Yuanxintec 製作
宜蘭壯圍實體電腦門市，2013 年開業：電腦組裝維修、筆電、網路與弱電工程、AI 軟體工程
門市：宜蘭縣壯圍鄉中央路二段258號
電話：03-9381251（11:00–21:00，無特定公休日）
官網：{0}
FB 粉專：https://www.facebook.com/YuanxinTec/",
       "Made by 元新電腦 Yuanxintec
A computer repair shop in Yilan, Taiwan, open since 2013. In Yilan we offer PC builds and repair, laptops, networking, CCTV and intercom installation, and custom AI software.
Phone: +886-3-9381251 (11:00–21:00 Taiwan time, no fixed day off)
Website: {0}
Facebook: https://www.facebook.com/YuanxinTec/", SHOP_URL)
}
const WM_DONE: u32 = WM_APP + 1;
const WM_READY: u32 = WM_APP + 2;
const MAX_NODES: usize = 5000; // 樹狀最多放幾個節點（同一個 DLL 只在第一次出現的地方展開）

// 圖示（圖示清單裡的位置）
const IC_EXE: i32 = 0;
const IC_OK: i32 = 1;
const IC_BAD: i32 = 2;
const IC_MISSING: i32 = 3;
const IC_GRAY: i32 = 4;

#[derive(Default, Clone, Copy)]
struct Ui {
    win: isize,
    status: isize,
    tree: isize,
    list: isize,
    detail: isize,
    out: isize,
    pick: isize,
    steam: isize,
    open: isize,
    font: isize,
    logo: isize,
    logo_w: i32,
    logo_h: i32,
    band: i32,
    k: f32,
}

#[derive(Default)]
struct Shared {
    busy: bool,
    done: Option<(Option<String>, Vec<Result<(Report, String, bool), String>>)>, // (遊戲名稱, 每支程式的結果)
    ready: Option<(String, bool)>,
}

static CFG: OnceLock<Cfg> = OnceLock::new();
static SHARED: Mutex<Option<Shared>> = Mutex::new(None);
thread_local! {
    static UI: Cell<Ui> = Cell::new(Ui::default());
    static REP: RefCell<Vec<Report>> = const { RefCell::new(Vec::new()) }; // 一支程式一份；從 Steam 選遊戲時會有好幾份
    static CUR: Cell<usize> = const { Cell::new(0) };                       // 右邊清單現在顯示第幾份
    static STATUS_COLOR: Cell<u32> = const { Cell::new(0) };
    static OUT_RED: Cell<bool> = const { Cell::new(false) };
}

fn ui() -> Ui {
    UI.with(Cell::get)
}

fn cfg() -> &'static Cfg {
    CFG.get().expect("視窗還沒設定")
}

fn shared<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    f(SHARED.lock().unwrap().get_or_insert_with(Shared::default))
}

fn h(x: isize) -> HWND {
    x as HWND
}

fn set_text(c: isize, s: &str) {
    unsafe { SetWindowTextW(h(c), w(&s.replace("\r\n", "\n").replace('\n', "\r\n")).as_ptr()) };
}

fn enable(c: isize, on: bool) {
    unsafe { EnableWindow(h(c), on as i32) };
}

fn panic_text(e: Box<dyn std::any::Any + Send>) -> String {
    let m = e.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| e.downcast_ref::<String>().cloned()).unwrap_or_default();
    L!("程式出錯了，請把這個畫面截圖回報：{}", "Something went wrong. Please report it with a screenshot of this window: {}", m)
}

// ---------------------------------------------------------------- 每個 DLL 怎麼顯示

fn problem(h: &Hit) -> bool {
    matches!(h.status, "missing" | "wrong_arch" | "bad_file" | "unreadable")
}

fn status_label(h: &Hit) -> String {
    let s = match h.status {
        "ok" => L!("正常", "OK"),
        "missing" => L!("找不到", "Missing"),
        "wrong_arch" => L!("位元不合", "Wrong bitness"),
        "bad_file" => L!("檔案損毀", "Damaged"),
        "unreadable" => L!("無法讀取", "Unreadable"),
        "api_set" => L!("系統虛擬", "API set"),
        "sxs" => "WinSxS".into(),
        x => x.into(),
    };
    if h.delay && problem(h) { L!("{}（次要）", "{} (minor)", s) } else { s }
}

fn icon_of(h: &Hit) -> i32 {
    match h.status {
        "ok" => IC_OK,
        "wrong_arch" | "bad_file" => IC_BAD,
        "missing" => IC_MISSING,
        _ => IC_GRAY,
    }
}

/// 清單、樹狀的字色（COLORREF 是 0x00BBGGRR）
fn color_of(h: &Hit) -> u32 {
    match h.status {
        "wrong_arch" | "bad_file" => 0x0020_20C0,
        "missing" => 0x0000_5AB4,
        "unreadable" | "api_set" | "sxs" => 0x0080_8080,
        _ => 0,
    }
}

/// 清單的排序：有問題的在上面（位元不合、壞檔 → 找不到 → 讀不到 → 次要），再來 WinSxS、正常，系統虛擬 DLL 最後
fn rank(h: &Hit) -> u8 {
    let r = match h.status {
        "wrong_arch" | "bad_file" => 0,
        "missing" => 1,
        "unreadable" => 2,
        "sxs" => 5,
        "ok" => 6,
        _ => 7,
    };
    if h.delay && r < 3 { r + 3 } else { r }
}

/// 下面說明區：點到的那個 DLL（None＝程式本身）
fn detail_text(rep: &Report, i: Option<usize>) -> String {
    let Some(h) = i.and_then(|i| rep.hits.get(i)) else {
        let mut s = rep.summary();
        let who = VerInfo { company: rep.company.clone(), product: rep.product.clone(), description: String::new() }.who();
        if !who.is_empty() {
            s += &L!("\n\n程式檔案資訊：{}", "\n\nProgram file info: {}", who);
        }
        return s;
    };
    let mut l = vec![format!("{} — {}", h.name, status_label(h))];
    // 先講會怎樣、怎麼修（最重要），再列細節
    let what = match h.status {
        "wrong_arch" => L!("會怎樣：Windows 跳 0xc000007b，程式開不起來", "What happens: Windows shows 0xc000007b and the program won't start"),
        "missing" => L!("會怎樣：開程式會跳「找不到 {}」或 0xc0000135", "What happens: the program shows \"{} was not found\" or 0xc0000135", h.name),
        _ => String::new(),
    };
    if !what.is_empty() {
        l.push(what + &if h.delay { L!("（延遲載入：用到那個功能才會出錯）", " (delay-loaded: only when that feature is used)") } else { String::new() });
        let fix = if !h.note.is_empty() { h.note.clone() } else if h.extra.is_empty() { L!("重新安裝那個軟體", "Reinstall that software") } else { String::new() };
        let fix = match (fix.is_empty(), h.extra.is_empty()) {
            (_, true) => fix,
            (true, false) => h.extra.clone(),
            _ => format!("{fix}{}{}", if is_zh() { "；" } else { ". " }, h.extra),
        };
        l.push(L!("怎麼修：{}", "How to fix: {}", fix));
    } else if !h.fix.is_empty() {
        l.push(L!("怎麼修：{}", "How to fix: {}", h.fix));
    } else if !h.note.is_empty() {
        l.push(h.note.clone());
    } else {
        l.push(L!("正常：檔案存在，位元相符。", "OK: found, and the bitness matches."));
    }
    l.push(String::new());
    l.push(L!("需要它的檔案：{}{}", "Needed by: {}{}", h.by,
              if h.delay { L!("（延遲載入：用到那個功能才載入）", " (delay-loaded: only loaded when that feature is used)") } else { String::new() }));
    if h.path.is_empty() {
        if h.status == "missing" {
            l.push(L!("檔案位置：依 Windows 搜尋 DLL 的順序都找過，沒有找到", "Where: not found anywhere in Windows' DLL search order"));
        }
    } else {
        l.push(L!("檔案位置：{}　{}", "Where: {}  {}", place_name(h.place), h.path));
        if h.machine != 0 {
            l.push(L!("位元：{}；程式是 {}", "Bitness: {}; the program is {}", arch_name(h.machine), rep.arch()));
        }
        let who = if h.company.is_empty() && h.product.is_empty() {
            version_info(Path::new(&h.path)).map(|v| v.who()).unwrap_or_default()
        } else {
            VerInfo { company: h.company.clone(), product: h.product.clone(), description: String::new() }.who()
        };
        if !who.is_empty() && h.extra.is_empty() {
            l.push(L!("檔案資訊：{}", "File info: {}", who));
        }
    }
    l.join("\n")
}

/// 點到第 r 份報告的某個 DLL（None＝那支程式本身）：右邊清單換成那一份，下面寫說明
fn show_detail(r: usize, i: Option<usize>) {
    if r != CUR.with(Cell::get) {
        CUR.with(|c| c.set(r));
        REP.with(|reps| {
            if let Some(rep) = reps.borrow().get(r) {
                unsafe { fill_list(rep) };
            }
        });
    }
    let t = REP.with(|reps| reps.borrow().get(r).map(|rep| detail_text(rep, i)));
    if let Some(t) = t {
        set_text(ui().detail, &t);
    }
}

// ---------------------------------------------------------------- 填清單和樹狀

unsafe fn lv_set(list: HWND, row: i32, col: i32, text: &str, img: Option<(i32, isize)>) {
    let mut t = w(text);
    let mut it: LVITEMW = std::mem::zeroed();
    it.iItem = row;
    it.iSubItem = col;
    it.pszText = t.as_mut_ptr();
    it.mask = LVIF_TEXT;
    if let Some((image, param)) = img {
        it.mask |= LVIF_IMAGE | LVIF_PARAM;
        it.iImage = image;
        it.lParam = param;
        SendMessageW(list, LVM_INSERTITEMW, 0, &it as *const _ as LPARAM);
    } else {
        SendMessageW(list, LVM_SETITEMTEXTW, row as WPARAM, &it as *const _ as LPARAM);
    }
}

unsafe fn tv_add(tree: HWND, parent: HTREEITEM, text: &str, img: i32, param: isize) -> HTREEITEM {
    let mut t = w(text);
    let mut ins: TVINSERTSTRUCTW = std::mem::zeroed();
    ins.hParent = parent;
    ins.hInsertAfter = TVI_LAST;
    ins.Anonymous.item.mask = TVIF_TEXT | TVIF_IMAGE | TVIF_SELECTEDIMAGE | TVIF_PARAM;
    ins.Anonymous.item.pszText = t.as_mut_ptr();
    ins.Anonymous.item.iImage = img;
    ins.Anonymous.item.iSelectedImage = img;
    ins.Anonymous.item.lParam = param;
    SendMessageW(tree, TVM_INSERTITEMW, 0, &ins as *const _ as LPARAM) as HTREEITEM
}

/// 樹狀節點的 lParam：第幾份報告（第幾支程式）＋第幾個 DLL（0＝程式本身）；-1＝不在清單裡
fn enc(r: usize, hit: Option<usize>) -> isize {
    ((r as isize) << 20) | hit.map_or(0, |i| i as isize + 1)
}

fn dec(p: isize) -> Option<(usize, Option<usize>)> {
    (p >= 0).then(|| ((p >> 20) as usize, ((p & 0xF_FFFF) as usize).checked_sub(1)))
}

struct TreeFill<'a> {
    r: usize,
    rep: &'a Report,
    idx: HashMap<String, usize>,
    expanded: HashSet<String>,
    count: usize,
    cap: usize,            // 這支程式最多放幾個節點
    marks: Vec<HTREEITEM>, // 有問題的節點：填完要展開給人看到
}

impl TreeFill<'_> {
    unsafe fn kids(&mut self, tree: HWND, parent: HTREEITEM, module: &str, depth: usize) {
        let Some(kids) = self.rep.children.get(module) else { return };
        if depth > 64 {
            return; // 故意做出來的超長相依鏈：不要把堆疊用完
        }
        for (name, delay) in kids {
            if self.count >= self.cap {
                return;
            }
            let l = name.to_lowercase();
            let hit = self.idx.get(&l).map(|&i| (i, &self.rep.hits[i]));
            let mut text = name.clone();
            if *delay {
                text += &L!("（延遲載入）", " (delay-loaded)");
            }
            if let Some((_, h)) = hit.filter(|(_, h)| problem(h)) {
                text += &format!(" — {}", status_label(h));
            }
            let item = tv_add(tree, parent, &text, hit.map_or(IC_GRAY, |(_, h)| icon_of(h)), hit.map_or(-1, |(i, _)| enc(self.r, Some(i))));
            self.count += 1;
            if hit.is_some_and(|(_, h)| problem(h) && !h.delay) {
                self.marks.push(item);
            }
            if self.rep.children.contains_key(&l) && self.expanded.insert(l.clone()) {
                self.kids(tree, item, &l, depth + 1);
            }
        }
    }
}

/// 右邊清單：一份報告的全部 DLL，有問題的排上面
unsafe fn fill_list(rep: &Report) {
    let list = h(ui().list);
    SendMessageW(list, LVM_DELETEALLITEMS, 0, 0);
    let mut order: Vec<usize> = (0..rep.hits.len()).collect();
    order.sort_by_key(|&i| (rank(&rep.hits[i]), rep.hits[i].name.to_lowercase()));
    let dash = "—";
    for (row, &i) in order.iter().enumerate() {
        let hh = &rep.hits[i];
        let row = row as i32;
        lv_set(list, row, 0, &status_label(hh), Some((icon_of(hh), i as isize)));
        lv_set(list, row, 1, &hh.name, None);
        lv_set(list, row, 2, &if hh.machine == 0 { dash.into() } else { arch_name(hh.machine) }, None);
        lv_set(list, row, 3, &if hh.place.is_empty() { dash.into() } else { place_name(hh.place).trim_start_matches("the ").to_string() }, None);
        lv_set(list, row, 4, &hh.by, None);
        lv_set(list, row, 5, &hh.path, None);
    }
    SendMessageW(list, LVM_SCROLL, (-100_000i32) as isize as WPARAM, 0); // 捲回最左邊：先看到狀態、DLL 那幾欄
}

/// 左邊樹狀：每支程式一個根；有問題的程式展開、有問題的 DLL 上層都展開。右邊清單放第 cur 份
unsafe fn fill(reps: &[Report], cur: usize) {
    let tree = h(ui().tree);
    fill_list(&reps[cur]);
    SendMessageW(tree, TVM_DELETEITEM, 0, TVI_ROOT as LPARAM);
    let many = reps.len() > 1;
    let (mut marks, mut roots) = (vec![], vec![]);
    let cap = (20_000 / reps.len()).clamp(300, MAX_NODES); // 一個遊戲 30 支程式時，每支各自有份，不會後面的全空
    for (r, rep) in reps.iter().enumerate() {
        let me = rep.exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let n = rep.problems.len();
        let label = if many && n > 0 {
            L!("{}（{}）— {} 個問題", "{} ({}) — {} problem(s)", me, rep.arch(), n)
        } else if many && rep.imports_empty() {
            L!("{}（{}）— 看不到要哪些 DLL", "{} ({}) — imports not visible", me, rep.arch())
        } else {
            L!("{}（{}）", "{} ({})", me, rep.arch())
        };
        let root = tv_add(tree, TVI_ROOT, &label, if many && n > 0 { IC_BAD } else { IC_EXE }, enc(r, None));
        let mut f = TreeFill {
            r,
            rep,
            idx: rep.hits.iter().enumerate().map(|(i, h)| (h.name.to_lowercase(), i)).collect(),
            expanded: HashSet::from([me.to_lowercase()]),
            count: 1,
            cap,
            marks: vec![],
        };
        f.kids(tree, root, &me.to_lowercase(), 0);
        if !many || n > 0 {
            SendMessageW(tree, TVM_EXPAND, TVE_EXPAND as WPARAM, root);
        }
        marks.extend(f.marks);
        roots.push(root);
    }
    for m in &marks {
        SendMessageW(tree, TVM_ENSUREVISIBLE, 0, *m);
    }
    SendMessageW(tree, TVM_SELECTITEM, TVGN_CARET as WPARAM, roots[cur]);
    SendMessageW(tree, TVM_ENSUREVISIBLE, 0, roots[0]);
    SendMessageW(tree, TVM_ENSUREVISIBLE, 0, roots[cur]);
}

// ---------------------------------------------------------------- 動作

/// 要檢查什麼：選的、拖進來的程式；或一個 Steam 遊戲（它資料夾裡的程式在背景找，大遊戲在傳統硬碟上要找好幾秒）
enum Job {
    Files(Vec<PathBuf>),
    Game(String, PathBuf),
}

fn start(job: Job) {
    if matches!(&job, Job::Files(v) if v.is_empty()) || shared(|s| std::mem::replace(&mut s.busy, true)) {
        return;
    }
    let u = ui();
    enable(u.pick, false);
    enable(u.steam, false);
    STATUS_COLOR.with(|c| c.set(0));
    set_text(u.status, &match &job {
        Job::Game(g, _) => L!("正在找 {} 的程式並檢查…", "Finding and checking {}'s programs…", g),
        Job::Files(v) => L!("檢查中：{}…", "Checking: {}…", v[0].display()),
    });
    unsafe { InvalidateRect(h(u.status), null(), 1) };
    let win = u.win;
    std::thread::spawn(move || {
        let (game, exes, none) = match job {
            Job::Files(v) => (None, v, String::new()),
            Job::Game(name, dir) => {
                let none = L!("{} 的資料夾裡找不到程式：{}", "No programs found in {}'s folder: {}", name, dir.display());
                (Some(name), crate::steam::game_programs(&dir), none)
            }
        };
        let results = if exes.is_empty() {
            vec![Err(none)]
        } else {
            exes.iter()
                .map(|e| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (cfg().check)(e))).unwrap_or_else(|p| Err(panic_text(p))))
                .collect()
        };
        shared(|s| s.done = Some((game, results)));
        unsafe { PostMessageW(h(win), WM_DONE, 0, 0) };
    });
}

unsafe fn on_done() {
    let u = ui();
    let done = shared(|s| {
        s.busy = false;
        s.done.take()
    });
    enable(u.pick, true);
    enable(u.steam, true);
    let Some((game, results)) = done else { return };
    let (mut reps, mut saved, mut errs, mut red) = (vec![], vec![], vec![], false);
    for r in results {
        match r {
            Ok((rep, s, failed)) => {
                reps.push(rep);
                saved.push((s, failed));
                red |= failed;
            }
            Err(e) => errs.push(e),
        }
    }
    if reps.is_empty() {
        STATUS_COLOR.with(|c| c.set(0x0020_20C0));
        set_text(u.status, &L!("無法檢查", "Couldn't check"));
        REP.with(|r| r.borrow_mut().clear());
        SendMessageW(h(u.list), LVM_DELETEALLITEMS, 0, 0);
        SendMessageW(h(u.tree), TVM_DELETEITEM, 0, TVI_ROOT as LPARAM);
        set_text(u.detail, &errs.join("\n"));
        InvalidateRect(h(u.status), null(), 1);
        return;
    }
    let bad = reps.iter().filter(|r| !r.problems.is_empty()).count();
    let head = if reps.len() == 1 {
        let (n, minor) = (reps[0].problems.len(), reps[0].minor.len());
        let s = if n == 0 && reps[0].imports_empty() {
            L!("無法檢查：看不到這支程式需要哪些 DLL（見下方說明）", "Not checked: this program doesn't show which DLLs it needs (see below)")
        } else if n == 0 {
            L!("沒找到缺檔或位元不合的 DLL", "No missing or mismatched DLLs found")
        } else {
            L!("找到 {} 個問題（點選紅色或橘色的項目，看怎麼修）", "Found {} problem(s). Click a red or orange one to see the fix", n)
        };
        if minor > 0 { s + &L!("；另有 {} 個次要", "; {} minor", minor) } else { s }
    } else {
        let g = game.unwrap_or_default();
        if bad == 0 {
            L!("{}：查了 {} 支程式，都沒找到缺檔或位元不合的 DLL", "{}: checked {} programs, no missing or mismatched DLLs", g, reps.len())
        } else {
            L!("{}：查了 {} 支程式，{} 支有問題（點選左邊標紅的項目查看）", "{}: checked {} programs, {} with problems (red on the left; click to see)", g, reps.len(), bad)
        }
    };
    let gray = reps.len() == 1 && bad == 0 && reps[0].imports_empty();
    STATUS_COLOR.with(|c| c.set(if gray { 0x0070_7070 } else if bad == 0 { 0x0000_8000 } else { 0x0020_20C0 }));
    set_text(u.status, &head);
    // 存成功幾份另外算（存不了的不算進「已儲存」）
    let ok: Vec<&String> = saved.iter().filter(|(_, f)| !f).map(|(s, _)| s).collect();
    let mut out = if cfg().save_as || saved.len() == 1 || ok.is_empty() {
        saved.last().map(|(s, _)| s.clone()).unwrap_or_default()
    } else {
        let mut s = L!("已儲存 {} 份結果（每支程式一份），最後一份：{}", "Saved {} reports (one per program); last: {}", ok.len(), ok.last().map(|s| s.as_str()).unwrap_or(""));
        if ok.len() < saved.len() {
            s += &L!("；{} 份未儲存", "; {} not saved", saved.len() - ok.len());
        }
        s
    };
    if !errs.is_empty() {
        out += &L!("；{} 支無法檢查：{}", "; {} couldn't be checked: {}", errs.len(), errs.join("；"));
    }
    OUT_RED.with(|c| c.set(red));
    set_text(u.out, &out);
    InvalidateRect(h(u.out), null(), 1);
    let cur = reps.iter().position(|r| !r.problems.is_empty()).unwrap_or(0);
    CUR.with(|c| c.set(cur));
    REP.with(|r| *r.borrow_mut() = reps);
    REP.with(|r| fill(&r.borrow(), cur));
    show_detail(cur, None);
    InvalidateRect(h(u.status), null(), 1);
}

fn on_pick() {
    if shared(|s| s.busy) {
        return;
    }
    if let Some(p) = ask_program(ui().win, "") {
        start(Job::Files(vec![p]));
    }
}

/// 從 Steam 遊戲庫選一個遊戲，查它資料夾裡的全部程式（有些遊戲從 Steam 開會沒反應、錯誤視窗不跳）
unsafe fn on_steam() {
    if shared(|s| s.busy) {
        return;
    }
    let u = ui();
    let games = crate::steam::steam_games();
    if games.is_empty() {
        // 寫在狀態列：不蓋掉最下面那行（PE 不能存檔的紅字警告）
        STATUS_COLOR.with(|c| c.set(0x0020_20C0));
        set_text(u.status, &L!("這台找不到 Steam 的遊戲庫（未安裝 Steam，或在 PE 裡：請用「選擇程式」）",
                               "No Steam library on this PC (no Steam, or WinPE): use \"Choose program\""));
        InvalidateRect(h(u.status), null(), 1);
        return;
    }
    let names: Vec<String> = games.iter().map(|g| g.name.clone()).collect();
    let Some(i) = pick_dialog(&names) else { return };
    let g = games[i].clone();
    start(Job::Game(g.name, g.dir));
}

// ---------------------------------------------------------------- 小對話框（Steam 遊戲清單、連接 AI 助手、關於）

const DLG_OK: i32 = 201;
const DLG_LIST: i32 = 202;
const DLG_COPY1: i32 = 203;
const DLG_COPY2: i32 = 204;
const DLG_COPY3: i32 = 205;
const DLG_SITE: i32 = 206;
const DLG_APP0: i32 = 207; // 「連接 AI 助手」三列的按鈕：207～209
const DLG_ADV: i32 = 210;
const LBN_DBLCLK: u32 = 2;

#[derive(Default)]
struct Dlg {
    done: bool,
    pick: Option<usize>,
    list: isize,
    note: isize,
    focus: isize, // 開出來之後鍵盤焦點放哪
    copies: [String; 3],
    rows: [(isize, isize); 3],            // 「連接 AI 助手」每一列的（狀態字, 按鈕）
    states: Vec<crate::connect::State>,  // 每一列現在的狀態（按鈕要接上還是拿掉）
    adv: bool,                           // 按了「進階」：關掉這個視窗後開手動設定
    close: isize,                        // 「關閉」按鈕（按完某一列、那列停用時焦點放這裡）
    done_at: u32,                        // 上一次接上／拿掉做完的時間（擋連點兩下的第二下）
}

thread_local!(static DLG: RefCell<Dlg> = RefCell::new(Dlg::default()));

fn dlg_finish(ok: bool) {
    DLG.with(|d| {
        let mut d = d.borrow_mut();
        d.pick = if ok && d.list != 0 { usize::try_from(unsafe { SendMessageW(h(d.list), LB_GETCURSEL, 0, 0) }).ok() } else { None };
        d.done = true;
    });
}

/// 複製到剪貼簿
unsafe fn copy_text(owner: HWND, s: &str) -> bool {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let u: Vec<u16> = s.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain(Some(0)).collect();
    // 先把文字放進記憶體，再清剪貼簿：中途失敗不會把使用者原本剪貼簿的東西弄丟；交給剪貼簿之前失敗要自己放掉
    let mem = GlobalAlloc(GMEM_MOVEABLE, u.len() * 2);
    if mem.is_null() {
        return false;
    }
    let p = GlobalLock(mem) as *mut u16;
    if p.is_null() || OpenClipboard(owner) == 0 {
        if !p.is_null() {
            GlobalUnlock(mem);
        }
        GlobalFree(mem);
        return false;
    }
    std::ptr::copy_nonoverlapping(u.as_ptr(), p, u.len());
    GlobalUnlock(mem);
    EmptyClipboard();
    let ok = !SetClipboardData(13, mem).is_null(); // 13＝CF_UNICODETEXT；成功後記憶體歸系統管
    CloseClipboard();
    if !ok {
        GlobalFree(mem);
    }
    ok
}

unsafe extern "system" fn dlg_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let (id, code) = ((wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as u32);
            match id {
                DLG_OK | 1 => dlg_finish(true), // 1＝Enter；AI 助手視窗沒有清單，等於關閉
                DLG_LIST if code == LBN_DBLCLK => dlg_finish(true),
                2 => dlg_finish(false), // 取消、Esc
                DLG_SITE => open_site(hwnd),
                DLG_APP0..=209 => on_ai_button((id - DLG_APP0) as usize),
                DLG_ADV => {
                    DLG.with(|d| d.borrow_mut().adv = true);
                    dlg_finish(false);
                }
                DLG_COPY1 | DLG_COPY2 | DLG_COPY3 => {
                    let (t, note) = DLG.with(|d| (d.borrow().copies[(id - DLG_COPY1) as usize].clone(), d.borrow().note));
                    let ok = copy_text(hwnd, &t);
                    set_text(note, &if ok { L!("已複製到剪貼簿", "Copied") } else { L!("複製失敗，請直接選取上面的文字複製", "Couldn't copy; select the text above and copy it") });
                }
                _ => {}
            }
            0
        }
        // 多行文字框收到 Tab 會送這個來（一般對話框由 Windows 處理，自畫的要自己換焦點），不處理就卡在文字框裡
        WM_NEXTDLGCTL => {
            let to = if lp & 0xFFFF != 0 { wp as HWND } else { GetNextDlgTabItem(hwnd, GetFocus(), (wp != 0) as i32) };
            if !to.is_null() {
                SetFocus(to);
            }
            0
        }
        WM_CLOSE => {
            dlg_finish(false);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 開一個小視窗，關掉才回來；build 放裡面的控制項：(視窗, 用戶區寬, 高)
unsafe fn modal(title: &str, cw: i32, chh: i32, build: impl FnOnce(HWND, i32, i32)) -> Option<usize> {
    let u = ui();
    let owner = h(u.win);
    let s = |v: i32| (v as f32 * u.k) as i32;
    let inst = GetModuleHandleW(null());
    let cls = w("DllMatchDlg");
    static REG: std::sync::Once = std::sync::Once::new();
    REG.call_once(|| {
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(dlg_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE + 1) as usize as HBRUSH,
            lpszMenuName: null(),
            lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);
    });
    let (style, ex) = (WS_POPUP | WS_CAPTION | WS_SYSMENU, WS_EX_DLGMODALFRAME);
    let mut rc = RECT { left: 0, top: 0, right: s(cw), bottom: s(chh) };
    AdjustWindowRectEx(&mut rc, style, 0, ex);
    let (fw, fh) = (rc.right - rc.left - s(cw), rc.bottom - rc.top - s(chh)); // 標題列、邊框
    // 螢幕放不下（PE 常是 800×600）就縮到工作區大小
    let mut wa: RECT = std::mem::zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut wa as *mut RECT).cast(), 0);
    let (cw, chh) = (s(cw).min(wa.right - wa.left - fw), s(chh).min(wa.bottom - wa.top - fh));
    let (ww, wh) = (cw + fw, chh + fh);
    let mut orc: RECT = std::mem::zeroed();
    GetWindowRect(owner, &mut orc);
    let x = (orc.left + (orc.right - orc.left - ww) / 2).clamp(wa.left, (wa.right - ww).max(wa.left));
    let y = (orc.top + (orc.bottom - orc.top - wh) / 2).clamp(wa.top, (wa.bottom - wh).max(wa.top));
    let dlg = CreateWindowExW(ex, cls.as_ptr(), w(title).as_ptr(), style, x, y, ww, wh, owner, null_mut(), inst, null());
    build(dlg, cw, chh);
    EnableWindow(owner, 0);
    ShowWindow(dlg, SW_SHOW);
    let focus = DLG.with(|d| d.borrow().focus);
    if focus != 0 {
        SetFocus(h(focus));
    }
    let mut m: MSG = std::mem::zeroed();
    let mut quit = None;
    while !DLG.with(|d| d.borrow().done) {
        let r = GetMessageW(&mut m, null_mut(), 0, 0);
        if r <= 0 {
            if r == 0 {
                quit = Some(m.wParam as i32); // 程式要結束了：跳出後再放回去，主迴圈才收得到
            }
            break;
        }
        if IsDialogMessageW(dlg, &m) == 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    if let Some(code) = quit {
        PostQuitMessage(code);
    }
    EnableWindow(owner, 1);
    DestroyWindow(dlg);
    SetForegroundWindow(owner);
    DLG.with(|d| d.borrow().pick)
}

unsafe fn dlg_child(dlg: HWND, class: &str, text: &str, style: u32, ex: u32, r: (i32, i32, i32, i32), id: i32) -> isize {
    let c = CreateWindowExW(ex, w(class).as_ptr(), w(text).as_ptr(), WS_CHILD | WS_VISIBLE | style, r.0, r.1, r.2, r.3,
                            dlg, id as isize as HMENU, GetModuleHandleW(null()), null());
    SendMessageW(c, WM_SETFONT, ui().font as WPARAM, 1);
    c as isize
}

/// Steam 遊戲清單：回傳選了第幾個
unsafe fn pick_dialog(names: &[String]) -> Option<usize> {
    DLG.with(|d| *d.borrow_mut() = Dlg::default());
    let k = ui().k;
    let s = |v: i32| (v as f32 * k) as i32;
    modal(&L!("從 Steam 遊戲庫選", "Choose from Steam library"), 460, 520, |dlg, cw, ch| {
        dlg_child(dlg, "STATIC", &L!("選那個打不開的遊戲（點兩下，或按「檢查這個遊戲」）：", "Pick the game that won't start (double-click, or click \"Check this game\"):"),
                  SS_NOPREFIX, 0, (s(12), s(10), cw - s(24), s(22)), 0);
        let list = dlg_child(dlg, "LISTBOX", "", WS_TABSTOP | WS_VSCROLL | 1 /* LBS_NOTIFY */, WS_EX_CLIENTEDGE,
                             (s(12), s(36), cw - s(24), ch - s(36) - s(56)), DLG_LIST);
        for n in names {
            SendMessageW(h(list), LB_ADDSTRING, 0, w(n).as_ptr() as LPARAM);
        }
        SendMessageW(h(list), LB_SETCURSEL, 0, 0);
        dlg_child(dlg, "BUTTON", &L!("檢查這個遊戲", "Check this game"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0,
                  (cw - s(12) - s(110) - s(8) - s(150), ch - s(46), s(150), s(34)), DLG_OK);
        dlg_child(dlg, "BUTTON", &L!("取消", "Cancel"), WS_TABSTOP, 0, (cw - s(12) - s(110), ch - s(46), s(110), s(34)), 2);
        DLG.with(|d| {
            let mut d = d.borrow_mut();
            d.list = list;
            d.focus = list;
        });
    })
}

/// 「說明 → 連接 AI 助手」的內容：(說明, [Claude Code 指令, Codex 指令, JSON 設定])，路徑用本工具實際的位置
fn mcp_help() -> (String, [String; 3]) {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "dll-match.exe".into());
    let q = serde_json::Value::from(exe.as_str()); // JSON 字串的跳脫寫法 TOML 也通用
    let cmd = format!("claude mcp add --scope user dll-match '--' \"{exe}\" --mcp");
    // Codex 寫法照 OpenAI 官方 MCP 文件（codex mcp add <名稱> -- <指令>；設定檔 ~/.codex/config.toml 的 [mcp_servers.<名稱>]）
    let codex = format!("codex mcp add dll-match '--' \"{exe}\" --mcp");
    let toml = format!("[mcp_servers.dll-match]\ncommand = {q}\nargs = [\"--mcp\"]");
    let json = format!("{{\n  \"mcpServers\": {{\n    \"dll-match\": {{\n      \"command\": {},\n      \"args\": [\"--mcp\"]\n    }}\n  }}\n}}",
                       q);
    let text = L!("這是什麼
Claude Code、Codex、Claude Desktop 這類 AI 助手，可以直接叫對號檢查程式，不用開這個視窗。設定好之後跟 AI 說：
　・「幫我查 D:\\Games\\XXX\\game.exe 為什麼打不開」
　・「列出這台的 Steam 遊戲」、「查一下 Steam 上的 XXX 為什麼開不了」
AI 會自己叫對號檢查，再用白話告訴你缺什麼、怎麼補。對號只讀檔案，不會執行程式、不改任何東西。

怎麼設定（只要做一次）
先把本工具放在固定的位置（例如 C:\\Tools\\），之後搬走就要重新設定。

1. Claude Code：在 PowerShell 貼上這一行（按「複製 Claude Code 指令」）：
{0}
　用「命令提示字元」的話，把 '--' 改成 --（不要引號）。

2. Codex（OpenAI；命令列和 VS Code 擴充共用設定）：在 PowerShell 貼上這一行（按「複製 Codex 指令」）：
{1}
　用「命令提示字元」的話，一樣把 '--' 改成 --。
　或是改成在 %USERPROFILE%\\.codex\\config.toml 的最後面加入這段（跟上面的指令二選一，兩個都做會重複、Codex 會無法讀取設定）：
{2}

3. Claude Desktop 或其他支援 MCP 的 AI 程式：在它的 MCP 伺服器設定加入這段（按「複製 JSON 設定」）：
{3}

4. 重新啟動那個 AI 程式，看到 dll-match 的工具就可以用了（Codex 可以用 codex mcp list 確認）。",
                  "What this is
AI assistants such as Claude Code, Codex and Claude Desktop can call Dll-match directly, without this window. Once set up, ask the AI:
  - \"Why won't D:\\Games\\XXX\\game.exe start?\"
  - \"List the Steam games on this PC\", \"Why won't XXX start on Steam?\"
The AI calls Dll-match, then explains in plain words what is missing and how to fix it. Dll-match only reads files; it never runs the program or changes anything.

How to set it up (once)
Put this tool in a permanent place first (for example C:\\Tools\\); if you move it later, set it up again.

1. Claude Code: paste this line into PowerShell (click \"Copy Claude Code command\"):
{0}
   In Command Prompt (cmd), write -- instead of '--' (no quotes).

2. Codex (OpenAI; the CLI and the VS Code extension share settings): paste this line into PowerShell (click \"Copy Codex command\"):
{1}
   In Command Prompt (cmd), write -- instead of '--' here too.
   Or instead add this at the end of %USERPROFILE%\\.codex\\config.toml (use either this or the command above, not both; a duplicate entry stops Codex from reading its settings):
{2}

3. Claude Desktop or another MCP-capable AI app: add this to its MCP server settings (click \"Copy JSON settings\"):
{3}

4. Restart that AI app; when the dll-match tools appear, it's ready (in Codex, check with codex mcp list).", cmd, codex, toml, json);
    (text, [cmd, codex, json])
}

/// 「說明 → 連接 AI 助手」：找這台裝了哪些 AI 程式，一鍵接上／拿掉；複製指令的手動設定放在「進階」
unsafe fn on_mcp() {
    DLG.with(|d| *d.borrow_mut() = Dlg::default());
    let k = ui().k;
    let s = |v: i32| (v as f32 * k) as i32;
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.display().to_string())).unwrap_or_default();
    modal(&L!("連接 AI 助手", "Use with AI assistants"), 660, 500, |dlg, cw, ch| {
        let intro = L!("讓 Claude、Codex 這類 AI 程式直接用對號幫你查。按「連接」之後，跟 AI 說「幫我查 D:\\Games\\XXX\\game.exe 為什麼打不開」，它會自己叫對號檢查，再用白話告訴你缺什麼、怎麼補。檢查程式時對號只讀檔案，不會執行那支程式。",
                       "Let AI apps such as Claude and Codex use Dll-match for you. After you click \"Connect\", ask the AI \"Why won't D:\\Games\\XXX\\game.exe start?\" and it runs Dll-match itself, then explains in plain words what is missing and how to fix it. When checking, Dll-match only reads files and never runs the program.");
        dlg_child(dlg, "STATIC", &intro, SS_NOPREFIX, 0, (s(12), s(12), cw - s(24), s(86)), 0);
        let tmp = std::env::temp_dir().to_string_lossy().to_lowercase();
        let place = if !tmp.is_empty() && dir.to_lowercase().starts_with(tmp.trim_end_matches('\\')) {
            // 從壓縮檔直接打開：檔案總管把它解到暫存資料夾，之後會被清掉，接上的路徑就斷了
            L!("對號目前在暫存資料夾裡（可能是直接從壓縮檔開啟的）：{}\n請先解壓縮到固定的位置（例如 C:\\Tools），從那裡開啟後再連接。",
               "Dll-match is running from a temporary folder (probably straight from the zip): {}\nExtract it to a permanent place first (for example C:\\Tools), open it from there, then connect.", dir)
        } else {
            L!("對號目前的位置：{}\n連接後請不要移動對號；若已移動，請回到這裡按「改用這一份」。",
               "Dll-match is in: {}\nDon't move it after connecting; if you do, come back and click \"Use this copy\".", dir)
        };
        dlg_child(dlg, "STATIC", &place, SS_NOPREFIX, 0, (s(12), s(104), cw - s(24), s(46)), 0);
        let mut rows = [(0isize, 0isize); 3];
        for (i, app) in crate::connect::APPS.iter().enumerate() {
            let y = s(160) + s(46) * i as i32;
            dlg_child(dlg, "STATIC", app.title(), SS_NOPREFIX, 0, (s(12), y + s(8), s(150), s(24)), 0);
            let st = dlg_child(dlg, "STATIC", "", SS_NOPREFIX | SS_ENDELLIPSIS, 0, (s(170), y + s(8), cw - s(170) - s(12) - s(150) - s(8), s(24)), 0);
            let b = dlg_child(dlg, "BUTTON", "", WS_TABSTOP, 0, (cw - s(12) - s(150), y, s(150), s(34)), DLG_APP0 + i as i32);
            rows[i] = (st, b);
        }
        let top = s(160) + s(46) * 3 + s(6);
        let note = dlg_child(dlg, "STATIC", "", SS_NOPREFIX, 0, (s(12), top, cw - s(24), ch - top - s(58)), 0);
        dlg_child(dlg, "BUTTON", &L!("進階：手動設定…", "Advanced: manual setup…"), WS_TABSTOP, 0, (s(12), ch - s(46), s(220), s(34)), DLG_ADV);
        let close = dlg_child(dlg, "BUTTON", &L!("關閉", "Close"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, (cw - s(12) - s(110), ch - s(46), s(110), s(34)), 2);
        DLG.with(|d| {
            let mut d = d.borrow_mut();
            d.rows = rows;
            d.note = note;
            d.focus = close;
            d.close = close;
        });
        ai_refresh();
    });
    if DLG.with(|d| d.borrow().adv) {
        on_mcp_manual();
    }
}

fn exe_path() -> String {
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default()
}

/// 重新看三個 AI 程式的狀態，更新每一列的字和按鈕
fn ai_refresh() {
    use crate::connect::{state, State, APPS};
    let exe = exe_path();
    let states: Vec<State> = APPS.iter().map(|&a| state(a, &exe)).collect();
    let rows = DLG.with(|d| d.borrow().rows);
    for (st, &(lbl, btn)) in states.iter().zip(rows.iter()) {
        let (t, b) = match st {
            State::Missing => (L!("未安裝", "Not installed on this PC"), L!("連接", "Connect")),
            State::Off => (L!("未連接", "Not connected"), L!("連接", "Connect")),
            State::On => (L!("已連接", "Connected"), L!("移除", "Remove")),
            State::Elsewhere(_) => (L!("已連接到其他位置的對號", "Connected to a copy in another folder"), L!("改用這一份", "Use this copy")),
            State::Unreadable => (L!("無法讀取設定檔，不會變更（請用「進階」）", "Can't read its settings; left alone (use Advanced)"), L!("連接", "Connect")),
        };
        set_text(lbl, &t);
        set_text(btn, &b);
        enable(btn, !matches!(st, State::Missing | State::Unreadable));
    }
    DLG.with(|d| d.borrow_mut().states = states);
}

/// 按某一列的按鈕：已連接就移除，否則連接（或改用這一份）
unsafe fn on_ai_button(i: usize) {
    use crate::connect::{connect, disconnect, State, APPS};
    let Some(st) = DLG.with(|d| d.borrow().states.get(i).cloned()) else { return };
    // 連點兩下的第二下（寫檔很快，第一下做完按鈕已經變成「移除」）：剛做完不到一個雙擊時間就不理
    let since = windows_sys::Win32::System::SystemInformation::GetTickCount().wrapping_sub(DLG.with(|d| d.borrow().done_at));
    if DLG.with(|d| d.borrow().done_at) != 0 && since < GetDoubleClickTime() + 100 {
        return;
    }
    let rows = DLG.with(|d| d.borrow().rows);
    rows.iter().for_each(|&(_, b)| enable(b, false));
    let old = SetCursor(LoadCursorW(null_mut(), IDC_WAIT)); // Claude Code 要跑它自己的指令，可能要等一兩秒
    let r = if st == State::On { disconnect(APPS[i]) } else { connect(APPS[i], &exe_path()) };
    SetCursor(old);
    // 等待期間多按的（連點兩下）丟掉，免得接上之後馬上又拿掉
    let mut m: MSG = std::mem::zeroed();
    while PeekMessageW(&mut m, null_mut(), WM_KEYFIRST, WM_KEYLAST, PM_REMOVE) != 0 {}
    while PeekMessageW(&mut m, null_mut(), WM_MOUSEFIRST, WM_MOUSELAST, PM_REMOVE) != 0 {}
    ai_refresh();
    DLG.with(|d| d.borrow_mut().done_at = windows_sys::Win32::System::SystemInformation::GetTickCount().max(1));
    let (b, close) = (rows[i].1, DLG.with(|d| d.borrow().close));
    SetFocus(h(if IsWindowEnabled(h(b)) != 0 { b } else { close })); // 停用按鈕時 Windows 會把焦點清掉，放回來
    set_text(DLG.with(|d| d.borrow().note), &r.unwrap_or_else(|e| e));
}

/// 「進階：手動設定」：給要自己設定的人（複製指令、JSON、TOML）
unsafe fn on_mcp_manual() {
    let (text, copies) = mcp_help();
    DLG.with(|d| *d.borrow_mut() = Dlg { copies, ..Dlg::default() });
    let k = ui().k;
    let s = |v: i32| (v as f32 * k) as i32;
    modal(&L!("手動設定 AI 助手（MCP）", "Manual setup for AI assistants (MCP)"), 760, 600, |dlg, cw, ch| {
        let e = dlg_child(dlg, "EDIT", "", ES_MULTILINE as u32 | ES_READONLY as u32 | ES_AUTOVSCROLL as u32 | WS_VSCROLL | WS_TABSTOP, WS_EX_CLIENTEDGE,
                          (s(12), s(12), cw - s(24), ch - s(12) - s(62) - s(28)), 0);
        set_text(e, &text);
        let by = ch - s(46);
        let note = dlg_child(dlg, "STATIC", "", SS_NOPREFIX, 0, (s(12), by - s(30), cw - s(24), s(22)), 0);
        dlg_child(dlg, "BUTTON", &L!("複製 Claude Code 指令", "Copy Claude Code command"), WS_TABSTOP, 0, (s(12), by, s(210), s(34)), DLG_COPY1);
        dlg_child(dlg, "BUTTON", &L!("複製 Codex 指令", "Copy Codex command"), WS_TABSTOP, 0, (s(12) + s(218), by, s(170), s(34)), DLG_COPY2);
        dlg_child(dlg, "BUTTON", &L!("複製 JSON 設定", "Copy JSON settings"), WS_TABSTOP, 0, (s(12) + s(396), by, s(170), s(34)), DLG_COPY3);
        dlg_child(dlg, "BUTTON", &L!("關閉", "Close"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, (cw - s(12) - s(110), by, s(110), s(34)), 2);
        DLG.with(|d| d.borrow_mut().note = note);
    });
}

/// 開元新電腦官網；開不了（WinPE 沒有預設瀏覽器，急診 ER 的 Chrome 可攜版也不會設成預設）就把網址秀出來
unsafe fn open_site(owner: HWND) {
    let r = ShellExecuteW(owner, w("open").as_ptr(), w(SHOP_URL).as_ptr(), null(), null(), SW_SHOWNORMAL);
    if (r as isize) <= 32 {
        let back = GetFocus(); // 提示框關掉後焦點放回原來的按鈕
        let t = L!("這台電腦沒有設定預設瀏覽器，無法開啟網頁。\n請自行開啟瀏覽器並輸入：{}\n（按 Ctrl+C 可以複製這段文字）",
                   "No default web browser is set up on this PC.\nOpen a browser and go to: {}\n(Press Ctrl+C to copy this text.)", SHOP_URL);
        MessageBoxW(owner, w(&t).as_ptr(), w(&L!("元新電腦官網", "Yuanxintec website")).as_ptr(), MB_OK | MB_ICONINFORMATION);
        if !back.is_null() {
            SetFocus(back);
        }
    }
}

/// 「說明 → 關於」：用可捲動、可選取的文字框（Windows 內建訊息框遇到中英混排的長句會算錯高度、切掉最後幾行）
unsafe fn on_about(text: &str) {
    DLG.with(|d| *d.borrow_mut() = Dlg::default());
    let k = ui().k;
    let s = |v: i32| (v as f32 * k) as i32;
    modal(&L!("關於", "About"), 640, 560, |dlg, cw, ch| {
        let e = dlg_child(dlg, "EDIT", "", ES_MULTILINE as u32 | ES_READONLY as u32 | ES_AUTOVSCROLL as u32 | WS_VSCROLL | WS_TABSTOP, WS_EX_CLIENTEDGE,
                          (s(12), s(12), cw - s(24), ch - s(12) - s(62)), 0);
        set_text(e, text);
        let by = ch - s(46);
        dlg_child(dlg, "BUTTON", &L!("開啟元新電腦官網", "Open Yuanxintec website"), WS_TABSTOP, 0, (s(12), by, s(220), s(34)), DLG_SITE);
        let close = dlg_child(dlg, "BUTTON", &L!("關閉", "Close"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, (cw - s(12) - s(110), by, s(110), s(34)), 2);
        DLG.with(|d| d.borrow_mut().focus = close); // 焦點放「關閉」：Enter 就關，文字也不會整段被選起來
    });
}

/// 「儲存結果…」（開源版）：一份就存成選的檔名；好幾份（Steam 遊戲）就都存進選的資料夾
unsafe fn on_save() {
    let u = ui();
    if shared(|s| s.busy) {
        set_text(u.out, &L!("檢查中，完成後才能儲存", "Still checking; save when it's done"));
        return;
    }
    let (n, name) = REP.with(|r| {
        let r = r.borrow();
        (r.len(), r.first().map(crate::result_name))
    });
    let Some(name) = name else {
        STATUS_COLOR.with(|c| c.set(0));
        set_text(u.status, &L!("尚無結果可以儲存，請先選擇程式", "Nothing to save yet. Choose a program first."));
        return;
    };
    let Some(mut p) = crate::ask_save(u.win, &name, n) else { return };
    if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt")) {
        // 打成 xxx.json 存成 xxx.txt＋xxx.json；其他副檔名就再接 .txt。換了名字，對話框沒問過的覆蓋要再問一次
        p = if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) { p.with_extension("txt") } else { PathBuf::from(format!("{}.txt", p.display())) };
        let ask = L!("{} 已存在，要取代嗎？", "{} already exists. Replace it?", p.display());
        if p.exists() && MessageBoxW(h(u.win), w(&ask).as_ptr(), w(&L!("儲存結果", "Save results")).as_ptr(), MB_YESNO | MB_ICONWARNING) != IDYES {
            return;
        }
    }
    let r: Result<String, String> = REP.with(|reps| {
        let reps = reps.borrow();
        if reps.len() == 1 {
            crate::save_as(&reps[0], &p).map(|t| L!("已儲存：{}（同資料夾另有一份同名的 .json）", "Saved: {} (plus a .json with the same name)", t.display()))
        } else {
            let dir = p.parent().map(Path::to_path_buf).unwrap_or_default();
            reps.iter().try_for_each(|rep| crate::save(rep, &dir).map(|_| ()))
                .map(|_| L!("已儲存 {} 份到：{}", "Saved {} reports to: {}", reps.len(), dir.display()))
        }
    });
    set_text(u.out, &r.unwrap_or_else(|e| L!("儲存失敗：{}", "Not saved: {}", e)));
}

fn on_open() {
    let u = ui();
    let Some(d) = (cfg().open_dir)() else {
        STATUS_COLOR.with(|c| c.set(0));
        set_text(u.status, &L!("尚未儲存過結果", "No results saved yet")); // 不蓋掉最下面那行（PE 不能存檔的紅字警告）
        return;
    };
    let p = d.display().to_string();
    let r = unsafe { ShellExecuteW(null_mut(), w("open").as_ptr(), w(&p).as_ptr(), null(), null(), SW_SHOWNORMAL) };
    if (r as isize) <= 32 {
        set_text(u.out, &L!("無法開啟檔案總管，結果位於：{}", "Couldn't open File Explorer. Results are in: {}", p));
    }
}

// ---------------------------------------------------------------- 版面

/// 視窗大小改變時重排：上面一排按鈕，中間左樹右表，下面說明，最下面一行存檔位置
unsafe fn layout() {
    let u = ui();
    if u.win == 0 || u.tree == 0 {
        return;
    }
    let s = |v: i32| (v as f32 * u.k) as i32;
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(h(u.win), &mut rc);
    let (cw, ch) = (rc.right, rc.bottom);
    let m = s(10);
    let (y0, bh) = (u.band + s(8), s(34));
    let mv = |c: isize, x: i32, y: i32, ww: i32, hh: i32| {
        MoveWindow(h(c), x, y, ww.max(0), hh.max(0), 1);
    };
    let mut x = m;
    for (c, ww) in [(u.pick, 150), (u.steam, 130), (u.open, 160)] {
        mv(c, x, y0, s(ww), bh);
        x += s(ww) + s(8);
    }
    mv(u.status, x + s(4), y0 + s(8), cw - m - x - s(4), s(22));
    let out_h = s(40); // 兩行：存檔路徑常常很長
    let out_y = ch - s(6) - out_h;
    mv(u.out, m, out_y, cw - 2 * m, out_h);
    let det_h = ((ch - u.band) / 4).clamp(s(90), s(170));
    let det_y = out_y - s(6) - det_h;
    mv(u.detail, m, det_y, cw - 2 * m, det_h);
    let y1 = y0 + bh + s(8);
    let mid = (det_y - s(6) - y1).max(s(40));
    let tw = (cw - 2 * m - s(6)) * 36 / 100;
    mv(u.tree, m, y1, tw, mid);
    mv(u.list, m + tw + s(6), y1, cw - 2 * m - tw - s(6), mid);
}

/// 狀態圖示：藍色方塊＝程式本身、綠色勾＝正常、紅色叉＝位元不合／壞檔、橘色問號＝找不到、灰色＝讀不到／系統虛擬／WinSxS
unsafe fn icons(sz: i32) -> HIMAGELIST {
    let il = ImageList_Create(sz, sz, ILC_COLOR32 | ILC_MASK, 5, 0);
    let dc0 = GetDC(null_mut());
    let mem = CreateCompatibleDC(dc0);
    let bmp = CreateCompatibleBitmap(dc0, sz * 5, sz);
    let old = SelectObject(mem, bmp as HGDIOBJ);
    let mask = 0x00FF_00FFu32;
    let bg = CreateSolidBrush(mask);
    FillRect(mem, &RECT { left: 0, top: 0, right: sz * 5, bottom: sz }, bg);
    DeleteObject(bg as HGDIOBJ);
    let pen = CreatePen(PS_SOLID, (sz / 8).max(2), 0x00FF_FFFF);
    let font = CreateFontW(-(sz * 4 / 5), 0, 0, 0, FW_BOLD as i32, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, ANTIALIASED_QUALITY as u32, 0, w("Arial").as_ptr());
    let f = |v: f32| (v * sz as f32) as i32;
    for (i, color) in [0x00EB_6325u32, 0x004A_A316, 0x0026_26DC, 0x0006_77D9, 0x0094_9494].into_iter().enumerate() {
        let x0 = i as i32 * sz;
        let br = CreateSolidBrush(color);
        let ob = SelectObject(mem, br as HGDIOBJ);
        let op = SelectObject(mem, GetStockObject(NULL_PEN));
        if i == 0 {
            Rectangle(mem, x0 + f(0.1), f(0.1), x0 + f(0.92), f(0.92));
        } else {
            Ellipse(mem, x0 + 1, 1, x0 + sz, sz);
        }
        SelectObject(mem, pen as HGDIOBJ);
        let line = |a: (f32, f32), b: (f32, f32)| {
            MoveToEx(mem, x0 + f(a.0), f(a.1), null_mut());
            LineTo(mem, x0 + f(b.0), f(b.1));
        };
        match i {
            0 => line((0.25, 0.32), (0.76, 0.32)),
            1 => {
                line((0.27, 0.52), (0.44, 0.70));
                line((0.44, 0.70), (0.75, 0.33));
            }
            2 => {
                line((0.33, 0.33), (0.68, 0.68));
                line((0.68, 0.33), (0.33, 0.68));
            }
            3 => {
                let of = SelectObject(mem, font as HGDIOBJ);
                SetBkMode(mem, TRANSPARENT as i32);
                SetTextColor(mem, 0x00FF_FFFF);
                SetTextAlign(mem, TA_CENTER);
                let q = w("?");
                TextOutW(mem, x0 + sz / 2, f(0.08), q.as_ptr(), 1);
                SelectObject(mem, of);
            }
            _ => line((0.32, 0.5), (0.68, 0.5)),
        }
        SelectObject(mem, op);
        SelectObject(mem, ob);
        DeleteObject(br as HGDIOBJ);
    }
    SelectObject(mem, old);
    ImageList_AddMasked(il, bmp, mask);
    DeleteObject(bmp as HGDIOBJ);
    DeleteObject(pen as HGDIOBJ);
    DeleteObject(font as HGDIOBJ);
    DeleteDC(mem);
    ReleaseDC(null_mut(), dc0);
    il
}

// ---------------------------------------------------------------- 視窗訊息

/// 清單或樹狀現在選著哪一項：(第幾份報告, 第幾個 DLL)
unsafe fn selected(list: bool) -> Option<(usize, Option<usize>)> {
    let u = ui();
    if list {
        let row = SendMessageW(h(u.list), LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM);
        let mut it: LVITEMW = std::mem::zeroed();
        it.mask = LVIF_PARAM;
        it.iItem = i32::try_from(row).ok().filter(|r| *r >= 0)?;
        SendMessageW(h(u.list), LVM_GETITEMW, 0, &mut it as *mut _ as LPARAM);
        Some((CUR.with(Cell::get), usize::try_from(it.lParam).ok()))
    } else {
        let item = SendMessageW(h(u.tree), TVM_GETNEXTITEM, TVGN_CARET as WPARAM, 0);
        if item == 0 {
            return None;
        }
        let mut it: TVITEMW = std::mem::zeroed();
        it.mask = TVIF_PARAM;
        it.hItem = item;
        SendMessageW(h(u.tree), TVM_GETITEMW, 0, &mut it as *mut _ as LPARAM);
        dec(it.lParam)
    }
}

unsafe fn custom_draw(lp: LPARAM, list: bool) -> LRESULT {
    let cd = &mut *(lp as *mut NMCUSTOMDRAW);
    match cd.dwDrawStage {
        CDDS_PREPAINT => CDRF_NOTIFYITEMDRAW as LRESULT,
        CDDS_ITEMPREPAINT if !list && cd.uItemState & CDIS_SELECTED != 0 => CDRF_DODEFAULT as LRESULT,
        CDDS_ITEMPREPAINT => {
            let p = cd.lItemlParam;
            let at = if list { usize::try_from(p).ok().map(|i| (CUR.with(Cell::get), Some(i))) } else { dec(p) };
            let c = at.and_then(|(r, i)| REP.with(|reps| reps.borrow().get(r).and_then(|rep| rep.hits.get(i?)).map(color_of)));
            let c = c.unwrap_or(0);
            if list {
                (*(lp as *mut NMLVCUSTOMDRAW)).clrText = c;
            } else {
                (*(lp as *mut NMTVCUSTOMDRAW)).clrText = c;
            }
            CDRF_NEWFONT as LRESULT
        }
        _ => CDRF_DODEFAULT as LRESULT,
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match (wp & 0xFFFF) as i32 {
                ID_PICK | 1 => on_pick(), // 1＝Enter
                ID_STEAM => on_steam(),
                ID_OPEN if cfg().save_as => on_save(),
                ID_OPEN => on_open(),
                ID_MCP if cfg().ai_connect => on_mcp(),
                ID_MCP => on_mcp_manual(),
                ID_SITE => open_site(hwnd),
                ID_ABOUT => {
                    if let Some(a) = &cfg().about {
                        on_about(a);
                    }
                }
                // 選單「語言」：選的跟現在不同才換（開一個那種語言的新視窗，這個關掉）
                id @ (ID_ZH | ID_EN) if (id == ID_ZH) != is_zh() && !shared(|s| s.busy) => {
                    if cfg().relaunch.as_ref().is_some_and(|f| f()) {
                        DestroyWindow(hwnd);
                    }
                }
                ID_EXIT => {
                    SendMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                _ => {}
            }
            0
        }
        WM_NOTIFY => {
            let hdr = &*(lp as *const NMHDR);
            let u = ui();
            let from = hdr.hwndFrom as isize;
            if from == u.list && hdr.code == NM_CUSTOMDRAW {
                return custom_draw(lp, true);
            }
            if from == u.tree && hdr.code == NM_CUSTOMDRAW {
                return custom_draw(lp, false);
            }
            if hdr.code == NM_SETFOCUS && (from == u.list || from == u.tree) {
                if let Some((r, i)) = selected(from == u.list) {
                    show_detail(r, i);
                }
            }
            if from == u.list && hdr.code == LVN_ITEMCHANGED {
                let nm = &*(lp as *const NMLISTVIEW);
                if nm.uNewState & LVIS_SELECTED != 0 && nm.uOldState & LVIS_SELECTED == 0 {
                    show_detail(CUR.with(Cell::get), usize::try_from(nm.lParam).ok());
                }
            }
            if from == u.tree && hdr.code == TVN_SELCHANGEDW {
                let nm = &*(lp as *const NMTREEVIEWW);
                if let Some((r, i)) = dec(nm.itemNew.lParam).filter(|_| nm.itemNew.hItem != 0) {
                    show_detail(r, i);
                }
            }
            0
        }
        WM_DROPFILES => {
            // 從檔案總管把程式拖進來（遠端時就是客人那台的檔案總管）
            let drop = wp as HDROP;
            let mut b = [0u16; 1024];
            let n = DragQueryFileW(drop, 0, b.as_mut_ptr(), b.len() as u32) as usize;
            DragFinish(drop);
            if n > 0 {
                start(Job::Files(vec![PathBuf::from(String::from_utf16_lossy(&b[..n.min(b.len())]))]));
            }
            0
        }
        WM_DONE => {
            on_done();
            0
        }
        WM_READY => {
            // 已經查過了就不蓋掉「已儲存：…」那行（命令列帶程式開窗時，背景確認可能比檢查晚完成）
            if let Some((t, red)) = shared(|s| s.ready.take()).filter(|_| REP.with(|r| r.borrow().is_empty())) {
                OUT_RED.with(|c| c.set(red));
                set_text(ui().out, &t);
                InvalidateRect(h(ui().out), null(), 1);
            }
            0
        }
        WM_SIZE => {
            layout();
            0
        }
        WM_GETMINMAXINFO => {
            let k = ui().k.max(1.0);
            let mm = &mut *(lp as *mut MINMAXINFO);
            mm.ptMinTrackSize = POINT { x: (640.0 * k) as i32, y: (480.0 * k) as i32 };
            0
        }
        WM_PAINT => {
            let u = ui();
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let br = CreateSolidBrush(0x000D_0B0B); // 跟 LOGO 底色一樣
            FillRect(dc, &RECT { left: 0, top: 0, right: rc.right, bottom: u.band }, br);
            DeleteObject(br as HGDIOBJ);
            if u.logo != 0 && u.logo_h > 0 {
                let mem = CreateCompatibleDC(dc);
                let old = SelectObject(mem, u.logo as HGDIOBJ);
                SetStretchBltMode(dc, HALFTONE);
                SetBrushOrgEx(dc, 0, 0, null_mut());
                StretchBlt(dc, 0, 0, u.logo_w * u.band / u.logo_h, u.band, mem, 0, 0, u.logo_w, u.logo_h, SRCCOPY);
                SelectObject(mem, old);
                DeleteDC(mem);
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_CTLCOLORSTATIC => {
            let u = ui();
            let c = if lp == u.status {
                Some(STATUS_COLOR.with(Cell::get))
            } else if lp == u.out {
                Some(if OUT_RED.with(Cell::get) { 0x0000_00C0 } else { 0 })
            } else {
                None
            };
            match c {
                Some(c) => {
                    SetTextColor(wp as HDC, c);
                    SetBkMode(wp as HDC, TRANSPARENT as i32);
                    GetSysColorBrush(COLOR_BTNFACE) as LRESULT
                }
                None => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
        WM_CLOSE => {
            let ask = L!("仍在檢查中，確定要結束嗎？（檢查結果可能不完整或未儲存）", "Still checking. Quit anyway? (Results may not be saved.)");
            if !shared(|s| s.busy) || MessageBoxW(hwnd, w(&ask).as_ptr(), w("對號 Dll-match").as_ptr(), MB_YESNO | MB_ICONWARNING) == IDYES {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 開視窗，關掉才回來
pub fn run(g: Gui) {
    let Gui { title, out_line, check, open_dir, save_as, ai_connect, about, relaunch, ready, file } = g;
    let (has_about, has_lang) = (about.is_some(), relaunch.is_some());
    if CFG.set(Cfg { check, open_dir, save_as, ai_connect, about, relaunch }).is_err() {
        return;
    }
    unsafe {
        SetProcessDPIAware();
        let icc = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_TREEVIEW_CLASSES | ICC_LISTVIEW_CLASSES };
        InitCommonControlsEx(&icc);
        let dc = GetDC(null_mut());
        let k = GetDeviceCaps(dc, LOGPIXELSY as i32) as f32 / 96.0; // 高解析螢幕放大
        ReleaseDC(null_mut(), dc);
        let s = |v: i32| (v as f32 * k) as i32;
        let face = w(if is_zh() { "Microsoft JhengHei UI" } else { "Segoe UI" });
        let font = |px: i32, bold: bool| {
            CreateFontW(-s(px), 0, 0, 0, if bold { FW_BOLD } else { FW_NORMAL } as i32, 0, 0, 0, DEFAULT_CHARSET as u32,
                        0, 0, CLEARTYPE_QUALITY as u32, 0, face.as_ptr())
        };
        let (f_big, f_norm) = (font(17, true), font(15, false));
        let inst = GetModuleHandleW(null());
        let cls = w("DllMatchMain");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: LoadIconW(inst, 1 as *const u16),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE + 1) as usize as HBRUSH,
            lpszMenuName: null(),
            lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);
        // 大小：想要 1080×760，螢幕放不下（PE 常是 800×600）就縮到工作區大小
        let mut wa: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut wa as *mut RECT).cast(), 0);
        let (ww, wh) = (s(1080).min(wa.right - wa.left), s(760).min(wa.bottom - wa.top));
        let (x, y) = (wa.left + (wa.right - wa.left - ww) / 2, wa.top + (wa.bottom - wa.top - wh) / 2);
        // 選單列（一般 Windows 軟體的樣子）：檔案、說明；語言只有開源版有
        let item = |m: HMENU, flags: u32, id: i32, text: &str| {
            AppendMenuW(m, flags, id as usize, w(text).as_ptr());
        };
        let bar = CreateMenu();
        let file_m = CreatePopupMenu();
        item(file_m, MF_STRING, ID_PICK, &L!("選擇程式(&O)…\tCtrl+O", "&Open program…\tCtrl+O"));
        item(file_m, MF_STRING, ID_STEAM, &L!("從 Steam 遊戲庫選(&S)…", "Choose from &Steam library…"));
        if save_as {
            item(file_m, MF_STRING, ID_OPEN, &L!("儲存結果(&A)…\tCtrl+S", "S&ave results…\tCtrl+S"));
        } else {
            item(file_m, MF_STRING, ID_OPEN, &L!("開啟結果資料夾(&R)", "Open &results folder"));
        }
        AppendMenuW(file_m, MF_SEPARATOR, 0, null());
        item(file_m, MF_STRING, ID_EXIT, &L!("結束(&X)", "E&xit"));
        AppendMenuW(bar, MF_POPUP, file_m as usize, w(&L!("檔案(&F)", "&File")).as_ptr());
        if has_lang {
            let lang_m = CreatePopupMenu();
            item(lang_m, MF_STRING | if is_zh() { MF_CHECKED } else { MF_UNCHECKED }, ID_ZH, "中文（繁體）");
            item(lang_m, MF_STRING | if is_zh() { MF_UNCHECKED } else { MF_CHECKED }, ID_EN, "English");
            AppendMenuW(bar, MF_POPUP, lang_m as usize, w(&L!("語言(&L)", "&Language")).as_ptr());
        }
        let help_m = CreatePopupMenu();
        item(help_m, MF_STRING, ID_MCP, &L!("連接 AI 助手（MCP）(&M)…", "Use with AI assistants (&MCP)…"));
        AppendMenuW(help_m, MF_SEPARATOR, 0, null());
        item(help_m, MF_STRING, ID_SITE, &L!("元新電腦官網(&W)", "Yuanxintec &website"));
        if has_about {
            item(help_m, MF_STRING, ID_ABOUT, &L!("關於對號 Dll-match(&A)", "&About 對號 Dll-match"));
        }
        AppendMenuW(bar, MF_POPUP, help_m as usize, w(&L!("說明(&H)", "&Help")).as_ptr());
        let win = CreateWindowExW(WS_EX_ACCEPTFILES, cls.as_ptr(), w(&title).as_ptr(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                                  x, y, ww, wh, null_mut(), bar, inst, null());
        let keys = [ACCEL { fVirt: FVIRTKEY | FCONTROL, key: b'O' as u16, cmd: ID_PICK as u16 },
                    ACCEL { fVirt: FVIRTKEY | FCONTROL, key: b'S' as u16, cmd: ID_OPEN as u16 }];
        let accel = CreateAcceleratorTableW(keys.as_ptr(), if save_as { 2 } else { 1 });
        let small = LoadImageW(inst, 1 as *const u16, IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), 0);
        SendMessageW(win, WM_SETICON, ICON_SMALL as WPARAM, small as LPARAM);
        let logo = LoadImageW(inst, 101 as *const u16, IMAGE_BITMAP, 0, 0, LR_CREATEDIBSECTION);
        let mut bm: BITMAP = std::mem::zeroed();
        if !logo.is_null() {
            GetObjectW(logo, size_of::<BITMAP>() as i32, (&mut bm as *mut BITMAP).cast());
        }
        let ctl = |class: &str, text: &str, style: u32, ex: u32, id: i32, f: HFONT| -> isize {
            let c = CreateWindowExW(ex, w(class).as_ptr(), w(text).as_ptr(), WS_CHILD | WS_VISIBLE | style, 0, 0, 10, 10,
                                    win, id as isize as HMENU, inst, null());
            SendMessageW(c, WM_SETFONT, f as WPARAM, 1);
            c as isize
        };
        let btn = |text: String, id: i32, f: HFONT| ctl("BUTTON", &text, WS_TABSTOP, 0, id, f);
        let mut u = Ui {
            win: win as isize,
            pick: ctl("BUTTON", &L!("選擇程式…", "Choose program…"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, ID_PICK, f_big),
            steam: btn(L!("從 Steam 選…", "From Steam…"), ID_STEAM, f_norm),
            open: btn(if save_as { L!("儲存結果…", "Save results…") } else { L!("開啟結果資料夾", "Open results folder") }, ID_OPEN, f_norm),
            font: f_norm as isize,
            status: ctl("STATIC", &L!("選一支打不開的程式（.exe），或直接把它拖到這個視窗上", "Choose the program that won't start (.exe), or drop it on this window"),
                        SS_NOPREFIX | SS_ENDELLIPSIS, 0, 0, f_norm),
            tree: ctl("SysTreeView32", "", WS_TABSTOP | TVS_HASLINES | TVS_LINESATROOT | TVS_HASBUTTONS | TVS_SHOWSELALWAYS, WS_EX_CLIENTEDGE, 0, f_norm),
            list: ctl("SysListView32", "", WS_TABSTOP | LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_SHAREIMAGELISTS, WS_EX_CLIENTEDGE, 0, f_norm),
            detail: ctl("EDIT", "", ES_MULTILINE as u32 | ES_READONLY as u32 | ES_AUTOVSCROLL as u32 | WS_VSCROLL, WS_EX_CLIENTEDGE, 0, f_norm),
            out: ctl("STATIC", &out_line, SS_NOPREFIX, 0, 0, f_norm),
            logo: logo as isize,
            logo_w: bm.bmWidth,
            logo_h: bm.bmHeight,
            band: s(76),
            k,
        };
        if u.logo == 0 {
            u.band = 0;
        }
        let (list, tree) = (h(u.list), h(u.tree));
        SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_GRIDLINES) as LPARAM);
        let il = icons(GetSystemMetrics(SM_CXSMICON));
        SendMessageW(list, LVM_SETIMAGELIST, LVSIL_SMALL as WPARAM, il);
        SendMessageW(tree, TVM_SETIMAGELIST, TVSIL_NORMAL as WPARAM, il);
        let cols = [(L!("狀態", "Status"), 120), (L!("DLL", "DLL"), 155), (L!("位元", "Bitness"), 120), (L!("檔案位置", "Found in"), 150),
                    (L!("需要它的檔案", "Needed by"), 170), (L!("完整路徑", "Full path"), 420)];
        for (i, (name, wd)) in cols.iter().enumerate() {
            let mut t = w(name);
            let mut c: LVCOLUMNW = std::mem::zeroed();
            c.mask = LVCF_TEXT | LVCF_WIDTH;
            c.cx = s(*wd);
            c.pszText = t.as_mut_ptr();
            SendMessageW(list, LVM_INSERTCOLUMNW, i as WPARAM, &c as *const _ as LPARAM);
        }
        set_text(u.detail, &L!("程式打不開（跳 0xc000007b、「找不到 xxx.dll」、「不是有效的應用程式」）時用：
1. 按「選擇程式…」選那支打不開的 .exe（或從檔案總管拖進這個視窗）；Steam 的遊戲可以按「從 Steam 選…」直接選遊戲名稱。
2. 左邊看哪個檔案需要哪個 DLL，右邊是全部 DLL：紅色是位元不合或檔案損毀、橘色是找不到。點一下，這裡會寫怎麼修。
3. {}

只讀檔案，不會執行那支程式，也不改任何東西。",
                               "Use this when a program won't start (0xc000007b, \"xxx.dll was not found\", \"not a valid Win32 application\"):
1. Click \"Choose program…\" and pick the .exe that won't start (or drag it from File Explorer onto this window). For Steam games, click \"From Steam…\" and pick the game by name.
2. The left side shows which file needs which DLL; the right side lists every DLL. Red means wrong bitness or damaged, orange means missing. Click one and this box explains how to fix it.
3. {}

Read-only: the program is not run and nothing is changed.",
                               if save_as {
                                   L!("檢查完不會自動存檔；需要保留請按「儲存結果…」（Ctrl+S），存成文字檔和 JSON，可以拿給技術人員或 AI 看。",
                                      "Results aren't saved automatically. To keep them, click \"Save results…\" (Ctrl+S) for a text file and JSON you can hand to a technician or an AI.")
                               } else {
                                   L!("結果也存成文字檔和 JSON，可以拿給技術人員或 AI 看。", "Results are also saved as a text file and JSON you can hand to a technician or an AI.")
                               }));
        DragAcceptFiles(win, 1);
        UI.with(|c| c.set(u));
        layout();
        ShowWindow(win, SW_SHOW);
        if let Some(r) = ready {
            let hw = win as isize;
            std::thread::spawn(move || {
                let v = std::panic::catch_unwind(std::panic::AssertUnwindSafe(r)).unwrap_or_else(|e| Some((panic_text(e), true)));
                shared(|s| s.ready = v);
                PostMessageW(h(hw), WM_READY, 0, 0);
            });
        }
        if let Some(f) = file {
            start(Job::Files(vec![f]));
        }
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if TranslateAcceleratorW(win, accel, &m) == 0 && IsDialogMessageW(win, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}
