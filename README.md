# 對號 Dll-match ｜ 程式打不開時查缺哪個 DLL

[English](#english)

Windows 程式打不開，跳出 0xc000007b、「找不到 xxx.dll」或「不是有效的應用程式」時，選那支程式，對號 Dll-match 會列出它要的 DLL 哪個找不到、哪個 32／64 位元對不上、哪個檔案損毀，並說明各自該怎麼補（例如該裝哪個 Visual C++ 可轉散發套件）。

- 只讀檔案：只讀程式和 DLL 的標頭與匯入表，不執行那支程式、不載入任何 DLL、不改任何東西，也不用系統管理員權限。
- 單一個 exe，不用安裝，也不用另外裝 VC++ 執行庫；WinPE 裡也能用。
- 畫面跟著 Windows 介面語言顯示中文或英文；選單「語言」或命令列 `--lang en`、`--lang zh` 可以換。
- 可以連接 AI agent：有命令列 JSON 輸出，也能當 MCP 伺服器，讓 Claude Code、Codex、Claude Desktop 這類 AI 直接呼叫。

由元新電腦 Yuanxintec 製作。原本是門市維修自用的工具，整理後開放原始碼。

## 為什麼做這個工具：電腦門市常遇到的「程式打不開」

我們是宜蘭壯圍的實體電腦門市（元新電腦），常有客人拿來「遊戲按了沒反應」「軟體一開就跳 0xc000007b」「說找不到某個 DLL」的電腦。這類問題大多出在同一件事：程式要的 DLL 少了、位元放錯了，或被換成不對的版本。修起來通常很快，難的是找出到底是哪一個檔案。門市實際遇到的痛點是這些：

1. 錯誤訊息不講人話。0xc000007b 只說「應用程式無法正確啟動」，不會告訴你是哪個檔案、哪裡不對，客人只能拿著截圖到處問。
2. 32 位元和 64 位元混在一起。32 位元的遊戲只要資料夾裡混進一份 64 位元的 DLL 就開不了，兩份檔名一模一樣，用肉眼分不出來。
3. 從 Steam 開，錯誤視窗常常不會跳出來，看起來就是「按了沒反應」，Windows 的事件紀錄也不一定有記，技術人員只能用猜的。
4. 網路上很常見的建議是去「DLL 下載網站」抓一個檔案丟進資料夾。抓到的版本或位元常常不對，還可能夾帶惡意程式，客人自己試過之後，問題反而更難查。
5. 不是微軟的 DLL（NVIDIA PhysX、OpenAL、顯示卡驅動附的元件、遊戲自己帶的）出問題時，不知道該重裝哪個套件，只好整個遊戲或整台重灌。
6. 現有的專業工具是給軟體開發人員用的：一次列出幾百個 DLL 和函式，不會告訴你哪一個才是問題、該怎麼修，而且只有英文。客人看不懂，店員也要花時間判讀。
7. 門市很多時候是用遠端（AnyDesk）幫客人看，或是在救機用的 WinPE 開機碟裡處理。這時候需要傳一個檔案過去就能查，不能先在客人電腦上安裝一堆東西。

一個真實案例：2026 年 12 月，我們用遠端幫一位高中同學看他的筆電，從 Steam 按「開始」玩《惡靈古堡4》完全沒反應，也沒有任何錯誤視窗。我們先懷疑螢幕更新率、再懷疑 OneDrive，繞了好幾輪；最後我們自己進遊戲資料夾去點執行檔（bio4.exe），才跳出 0xc000007b，這時才知道程式根本沒啟動成功，只是從 Steam 開的時候錯誤不會跳出來。原因是遊戲資料夾裡多了一份不該在那裡的 d3dx9_43.dll。把它移走、再裝微軟官方的 DirectX 安裝程式，遊戲就開得起來了。要是一開始就有工具直接指出「這一份檔案不對」，就不用繞那幾輪。對號就是因為這個案子做的。

## 為什麼自己寫，不直接用現成的工具

排查那個案子時，我們用的是開源的 [Dependencies](https://github.com/lucasg/Dependencies)（lucasg 製作）。它是很好的工具，對號要檢查哪些項目也參考了它。但要放進門市每天的流程，有幾個地方不方便：

- 它要另外安裝 Visual C++ 可轉散發套件才能正常執行（它的說明書這樣寫）。救機用的 WinPE 開機碟、剛重灌好的電腦，通常都還沒有這個套件。
- 最新版是 2021 年 10 月的 v1.11.1，之後就沒有再出新版。
- 它是給開發人員看的，判讀全靠經驗；沒有中文，也不會告訴你怎麼修。
- 想直接改它的程式碼也不行：它夾帶的 phlib 來自 Process Hacker，是 GNU GPL 第 3 版授權，改了就要整個專案照 GPL 第 3 版公開。

所以我們用 Rust 從頭寫了一支，只做維修真正需要的那一塊：

- 一個 exe，不用安裝、不用另外裝執行庫，WinPE 裡也能用，遠端傳過去就能查。
- 只把有問題的挑出來，用白話寫「會怎樣」和「怎麼修」，連該裝哪個 Visual C++ 套件、該驗證哪個 Steam 遊戲都寫好。
- 可以直接從 Steam 遊戲庫選遊戲，一次查整個遊戲資料夾。
- 只讀檔案，不執行那支程式、不改任何東西，在客人的電腦上用比較放心。
- 支援 MCP（Model Context Protocol，讓 AI 直接使用工具的開放標準）：Claude、Codex 這類 AI 助手可以自己叫對號檢查，再用白話告訴客人缺什麼、怎麼補；視窗裡「說明 → 連接 AI 助手」按一下「連接」就設定好。
- 中文、英文介面。

程式碼是我們自己寫的，沒有使用 Dependencies 或 Process Hacker 的任何原始碼，所以能用 MIT 授權開放給大家用。

![對號 Dll-match：32 位元的遊戲資料夾裡放了一份 64 位元的 d3dx9_43.dll，造成 0xc000007b](docs/screenshots/zh-wrong-bitness.png)

左邊的樹狀圖列出哪個檔案需要哪個 DLL，右邊是全部 DLL（紅色＝位元不合或檔案損毀、橘色＝找不到），下面寫「會怎樣」和「怎麼修」。點 Steam 遊戲缺的 DLL，會直接給驗證遊戲檔案的步驟：

![對號 Dll-match：Steam 遊戲缺 steam_api.dll 時的補法](docs/screenshots/zh-steam-missing.png)

（截圖裡的「示範遊戲」是測試用的假程式。）

## 下載

到 [Releases](../../releases/latest) 下載 `dll-match-1.0.1-windows-x64.zip`，解壓縮後直接執行 `dll-match.exe`，不用安裝，也不用系統管理員權限。需要 64 位元的 Windows 10 或 11。

這個 exe 沒有數位簽章，第一次執行時 Windows 可能跳出「Windows 已保護您的電腦」，按「其他資訊」再按「仍要執行」就可以。

## 怎麼用

1. 執行 `dll-match.exe`。
2. 按「選擇程式…」（或選單「檔案 → 選擇程式」、Ctrl+O）選那支打不開的 .exe，或從檔案總管把它拖進視窗。
3. 左邊的樹狀圖列出哪個檔案需要哪個 DLL，右邊是全部 DLL 的清單：紅色是位元不合或檔案損毀，橘色是找不到，有問題的排在最上面。
4. 點一下有問題的那個，下面會寫「會怎樣」和「怎麼修」，還有需要它的檔案、檔案位置、檔案資訊（公司和產品名稱）。

檢查完不會自動存檔。需要保留請按「儲存結果…」（Ctrl+S），存成文字檔，旁邊多一份同名的 JSON，可以拿給技術人員或 AI 看；從 Steam 選的遊戲會有好幾份，都存在你選的資料夾。

把程式直接拖到 `dll-match.exe` 的圖示上也可以，會開視窗並直接檢查那支。

Steam 的遊戲：按「從 Steam 選…」（或選單「檔案 → 從 Steam 遊戲庫選」），直接選遊戲名稱，不用自己找 exe。對號會把那個遊戲資料夾裡的程式全部查一遍（往下 6 層、大的排前面、最多 30 支；略過 `_CommonRedist` 這類可轉散發套件資料夾，和解除安裝、當機回報、安裝程式），左邊每支程式一個分支，有問題的會標紅。有些遊戲從 Steam 開會「沒反應」、錯誤視窗不跳，就用這個。只讀得到正在執行的這台 Windows 的 Steam（WinPE 裡沒辦法）。看不到要哪些 DLL 的程式（加殼的反作弊程式、部分 .NET 程式）會標出來，不會說成沒問題。

## 不用了怎麼收尾

對號不用安裝，也不寫登錄檔。視窗查完不留檔案，只有按「儲存結果…」才會存到你選的地方。不用了：連接過 AI 助手的話，先在「說明 → 連接 AI 助手」按「移除」，再把對號的資料夾刪掉就好。連接過 Claude Desktop 或 Codex 的話，它們的設定資料夾裡會留一份 `.dll-match.bak`（對號第一次改之前的原樣），確認都正常就可以刪。命令列 `--check` 的結果存在本工具旁的 `dll-match-results`，可以直接刪。

## 它會查什麼

- 照 Windows 找 DLL 的順序（API set、KnownDLLs、程式資料夾、系統資料夾、Windows 資料夾、PATH）一個個找，包含延遲載入的 DLL。
- 64 位元 Windows 上的 32 位元程式會改到 SysWOW64 找（含檔案系統重新導向）。
- 程式自帶的 DLL 會再往下追它們要的 DLL。
- 比對位元數：程式和 DLL 一個 32 位元、一個 64 位元，就是 0xc000007b 最常見的原因。
- 常見缺檔會給補法：Visual C++ 2010～2022 執行庫、DirectX 9 舊元件（d3dx9_43.dll 這類）、Universal C Runtime、除錯版執行庫。
- 不是微軟的 DLL 出問題時：讀檔案自己寫的公司和產品名稱、寫出要它的是哪個程式；程式在 Steam 或 Epic 的遊戲資料夾裡時，給「驗證遊戲檔案」的步驟；NVIDIA PhysX、OpenAL、顯示卡驅動附的元件（nvcuda、nvapi、vulkan-1、OpenCL）給補法；也提醒不要從「DLL 下載網站」抓單一檔案。

看不到的部分（報告裡也會列）：程式執行中才載入的元件、DLL 版本太舊（「找不到程序進入點」、0xc0000139）、side-by-side 組件的版本、.NET 程式用到的 .NET 元件。

## 命令列

```
dll-match.exe --check <程式> [--windows <磁碟或 Windows 資料夾>] [--out <資料夾>]
```

不開視窗，印一行 JSON，結果存到 `--out`（預設本工具旁的 `dll-match-results`）。結束碼：0 沒找到問題、1 有問題、2 未完成（無法檢查、無法存檔，或看不到程式需要哪些 DLL）。

```
dll-match.exe --list-steam
dll-match.exe --check-steam <遊戲名稱或 appid> [--out <資料夾>]
```

`--list-steam` 列出這台的 Steam 遊戲；`--check-steam` 查那個遊戲資料夾裡的全部程式，每支存一份，印一行 JSON（`game`、`programs_checked`、`programs_with_problems`、`programs[]`）。這是視窗程式，在 cmd 要拿結束碼請用 `start /wait`，PowerShell 用 `Start-Process -Wait -PassThru`。

`--windows` 用來對照另一個 Windows，例如接在這台的另一顆硬碟（`--windows E:`）。`--lang en` 或 `--lang zh` 指定說明文字的語言。

## 連接 AI agent（MCP）

視窗裡的「說明 → 連接 AI 助手」會自動找這台有沒有裝 Claude Desktop、Claude Code、Codex，有裝的按「連接」就設定好，按「移除」就取消連接。第一次改 Claude Desktop 或 Codex 的設定檔之前，會在同一個資料夾留一份原樣（原檔名加 `.dll-match.bak`，之後不覆蓋）；Claude Code 是用它自己的 `claude mcp` 指令改。設定檔讀不懂（不是 UTF-8、格式壞掉、有認不出的寫法）就不動它。Claude Desktop 要先完全結束才能連接或移除（執行中修改，它可能會覆寫這次的設定）；Claude Code、Codex 連接後重新啟動就能用。Claude Desktop 商店版的設定檔不在官方文件寫的 `%APPDATA%\Claude\`，而在 `%LOCALAPPDATA%\Claude-Data\` 底下，兩個位置都會找。要自己設定的人看下面，或按視窗裡的「進階：手動設定…」。

`dll-match.exe --mcp` 會以 MCP 伺服器（stdio）執行，提供三個唯讀工具：

- `check_program`：查一支程式。參數 `path`（必填，完整路徑）、`windows`（選填，同命令列的 `--windows`）。
- `list_steam_games`：列出這台裝的 Steam 遊戲（appid、名稱、資料夾）。
- `check_steam_game`：參數 `game`（遊戲名稱的一部分或 appid），查那個遊戲資料夾裡的全部程式。回傳 `game`、`programs_checked`、`programs_with_problems`、`programs[]`（每支：`program`、`machine_text`、`problem_count`、`imports_empty`，有問題才有 `problems`、`minor`）、`not_checked`（整批一份）；太長時多一個 `truncated` 說明沒列出的支數。
- `check_program` 回傳：跟存檔同格式的 JSON，但 `dlls` 只列有問題的（和 VC++ 2005／2008 這類無法確認的），正常的只給個數（`dlls_not_listed`），以免 AI 的對話被上百行正常 DLL 塞滿。
- 支援新版 MCP（2026-07-28，`server/discover`）和舊版（2025-11-25 以前的 `initialize` 握手）。

Claude Code：

```
claude mcp add --scope user dll-match -- "C:\Tools\dll-match\dll-match.exe" --mcp
```

在 PowerShell 裡請把 `--` 加上引號寫成 `'--'`，PowerShell 才會原樣傳過去。

Codex（OpenAI；命令列和 VS Code 擴充共用設定）：

```
codex mcp add dll-match -- "C:\Tools\dll-match\dll-match.exe" --mcp
```

PowerShell 一樣要寫成 `'--'`。或是改成在 `%USERPROFILE%\.codex\config.toml`（官方文件寫作 `~/.codex/config.toml`）的最後面加入下面這段；跟上面的指令二選一，兩個都做會重複、Codex 會無法讀取設定：

```toml
[mcp_servers.dll-match]
command = "C:\\Tools\\dll-match\\dll-match.exe"
args = ["--mcp"]
```

加好之後用 `codex mcp list` 確認。寫法依照 [OpenAI Codex 的 MCP 文件](https://developers.openai.com/codex/mcp)。

其他支援 MCP 的程式（例如 Claude Desktop）：在它的 MCP 伺服器設定加上

```json
{
  "mcpServers": {
    "dll-match": {
      "command": "C:\\Tools\\dll-match\\dll-match.exe",
      "args": ["--mcp"]
    }
  }
}
```

## JSON 欄位

`schema` 是 `dll-match.report/1`。主要欄位：

- `time`：執行那台電腦的本機時間（WinPE 裡的時區設定常常不對，時間可能差幾小時）。
- `mode`：`live`（正在執行的這個 Windows）或 `offline`（另一個 Windows）。
- `program`：`path`、`machine`（PE 檔頭的機器碼）、`machine_text`、`dotnet`、`anycpu`、`error`、`company`、`product`（檔案裡寫的）、`store`（`steam`、`epic` 或空的）、`imports_empty`（看不到它要哪些 DLL：加殼或 .NET，不能當成沒問題）。
- `problems`、`minor`：`[{ code, text }]`，照嚴重度排；`minor` 是延遲載入的，用到那個功能才會出錯。`code` 有 `PROGRAM_SHORTCUT`、`PROGRAM_UNREADABLE`、`PROGRAM_BAD`、`PROGRAM_DAMAGED`、`PROGRAM_64_ON_32`、`PROGRAM_ARCH`、`DLL_WRONG_ARCH`、`DLL_BAD_FILE`、`DLL_MISSING`、`DLL_UNREADABLE`。
- `dlls`：`[{ name, by, delay, status, path, place, machine, machine_text, note, company, product, extra }]`（`company`、`product` 只有出問題又讀得到的才有；`extra` 是不是微軟的 DLL 多給的說明）；`status` 是 `ok`、`missing`、`wrong_arch`、`bad_file`、`unreadable`、`api_set`、`sxs`。
- `not_checked`：這次檢查看不到的範圍。
- `lang`：說明文字用的語言（`zh` 或 `en`）；`code`、`status` 這類代碼不分語言。

## 從原始碼建置

需要 Windows 和 Rust（MSVC 工具鏈）。

```
cargo build --release
cargo test
```

執行檔在 `target\release\dll-match.exe`。C 執行環境靜態連結，產出的 exe 不需要另外裝 VC++ 執行庫。

## 致謝

檢查項目參考了 [Dependencies](https://github.com/lucasg/Dependencies)（lucasg，MIT 授權）。對號 Dll-match 的程式碼是獨立撰寫的，沒有使用 Dependencies 的原始碼。找 DLL 的順序與 PE 格式依照微軟公開文件，出處寫在原始碼註解裡。

## 授權

程式碼採 [MIT 授權](LICENSE)。「元新電腦」「Yuanxintec」「對號 Dll-match」名稱、鷹形 LOGO 與 `app/assets` 裡的圖檔（程式圖示、視窗橫幅）不在 MIT 授權範圍內，見 [TRADEMARKS.md](TRADEMARKS.md)。用到的第三方元件與授權見 [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt)；下載的 exe 裡靜態連結了 Microsoft 的 C 執行環境，那部分屬於 Microsoft、不在 MIT 授權範圍，使用條件也寫在同一個檔案裡。

本工具與 Microsoft 無關，也沒有經過 Microsoft 認可。Microsoft、Windows、Visual C++、Visual Studio、DirectX、.NET 是 Microsoft 的商標；Snapdragon 是 Qualcomm 的商標。

---

## English

When a Windows program won't start with 0xc000007b, "xxx.dll was not found" or "not a valid Win32 application", choose that program and 對號 Dll-match lists which DLL is missing, which is 32/64-bit mismatched and which is damaged, and how to fix each (for example, which Visual C++ Redistributable to install).

- Read-only: it reads only the headers and import tables of the program and its DLLs. The program is not run, no DLL is loaded, nothing is changed, and no administrator rights are needed.
- A single exe with no installer and no VC++ runtime required. It also works in WinPE.
- The interface follows the Windows display language (Chinese or English); switch it from the Language menu or with `--lang en` / `--lang zh` on the command line.
- Ready for AI agents: JSON output on the command line, and an MCP server mode so Claude Code, Codex, Claude Desktop and similar tools can call it directly.

Made by 元新電腦 Yuanxintec, a computer repair shop in Yilan, Taiwan. It started as an in-house tool for our shop and is now open source.

### Why we built it: "this program won't start" is a common case at a repair shop

We are 元新電腦 Yuanxintec, a computer repair shop in Yilan, Taiwan. Customers often bring in PCs where a game does nothing when clicked, an app fails with 0xc000007b, or Windows says a DLL was not found. Most of the time the cause is the same: a DLL the program needs is missing, has the wrong bitness, or was replaced with the wrong version. The fix is usually quick; finding which file is the hard part. These are the pain points we see:

1. The error messages don't help. 0xc000007b only says "The application was unable to start correctly", not which file is wrong or why.
2. 32-bit and 64-bit files get mixed up. A 32-bit game stops working if a single 64-bit DLL ends up in its folder, and the two files have exactly the same name.
3. Games started from Steam often show no error at all; they just do nothing, and the Windows event log may not record anything either.
4. Common advice online is to grab a single file from a "DLL download" website. The version or bitness is often wrong, the file may carry malware, and the problem gets harder to trace.
5. When a non-Microsoft DLL fails (NVIDIA PhysX, OpenAL, graphics driver components, files shipped with a game), nobody knows which package to reinstall, so people reinstall the whole game or even Windows.
6. Existing tools are made for software developers: they list hundreds of DLLs and functions without saying which one is the problem or how to fix it, and they are English-only.
7. We often help customers over remote desktop (AnyDesk) or from a WinPE rescue disk, so the tool has to be a single file we can send over, with nothing to install on the customer's PC.

A real case: in December 2026, we were helping a high-school friend over remote desktop. Starting Resident Evil 4 from Steam on their laptop did nothing, with no error message. We suspected the display refresh rate, then OneDrive, and went around in circles. Only when we went into the game folder ourselves and ran the exe (bio4.exe) did 0xc000007b appear; the game had never started at all, but the error doesn't show up when launching from Steam. The game folder had an extra d3dx9_43.dll that didn't belong there. Removing it and installing Microsoft's official DirectX runtime fixed the game. A tool that pointed straight at that one file would have saved all those rounds. That case is why Dll-match exists.

### Why we wrote our own instead of using an existing tool

For that case we used the open-source [Dependencies](https://github.com/lucasg/Dependencies) by lucasg. It's a great tool, and Dll-match's list of checks was informed by it. But it didn't fit a repair shop's daily work:

- It needs the Visual C++ Redistributable installed to run properly (as its README says). WinPE rescue disks and freshly installed PCs usually don't have it.
- Its latest release is v1.11.1 from October 2021.
- It's written for developers: reading the results takes experience, and it doesn't say how to fix anything.
- Modifying its code wasn't an option either: it bundles phlib from Process Hacker, licensed under the GNU GPL version 3, which would put the whole project under the GPL.

So we wrote a new tool in Rust that does only what repairs need:

- One exe with nothing to install and no runtime to add; it runs in WinPE and can be sent over remote desktop.
- It picks out only the problems and explains in plain words what happens and how to fix it, down to which Visual C++ package to install or which Steam game to verify.
- Pick a game from your Steam library and check its whole folder at once.
- Read-only: it never runs the program or changes anything, which matters on a customer's PC.
- MCP support (Model Context Protocol, the open standard for letting AI use tools): AI assistants such as Claude and Codex can run Dll-match themselves and explain in plain words what is missing and how to fix it; Help → Use with AI assistants sets it up with one click.
- Chinese and English interface.

The code is our own and uses no source code from Dependencies or Process Hacker, so it can be released under the MIT License.

![對號 Dll-match in English: a Steam game missing steam_api.dll, and a 64-bit d3dx9_43.dll in a 32-bit game folder](docs/screenshots/en-steam-missing.png)

The left side shows which file needs which DLL; the right side lists every DLL (red = wrong bitness or damaged, orange = missing); the bottom explains what happens and how to fix it. (The "示範遊戲" in the screenshots is a fake test program.)

### Download

Get `dll-match-1.0.1-windows-x64.zip` from [Releases](../../releases/latest), unzip it and run `dll-match.exe`. No installation and no administrator rights needed. Requires 64-bit Windows 10 or 11.

The exe is not code-signed, so on first run Windows may show "Windows protected your PC". Click "More info", then "Run anyway".

### Usage

1. Run `dll-match.exe`.
2. Click "Choose program…" (or File → Open program, Ctrl+O) and pick the .exe that won't start, or drag it from File Explorer onto the window.
3. The left side is a tree of which file needs which DLL; the right side lists every DLL. Red means wrong bitness or damaged, orange means missing, and problems are listed first.
4. Click a problem to see what happens and how to fix it, plus where it was found, what needs it, and the company and product names written in the file.

Results aren't saved automatically. To keep them, click "Save results…" (Ctrl+S): you get a text file plus a JSON with the same name, ready to hand to a technician or an AI. A Steam game gives several reports, all saved into the folder you choose.

You can also drop a program onto the `dll-match.exe` icon to open the window and check it right away.

For Steam games, click "From Steam…" (or File → Choose from Steam library) and pick the game by name; no need to find the exe. Dll-match checks every program in that game's folder (up to six folders deep, largest first, up to 30; skipping redistributable folders such as `_CommonRedist`, and uninstallers, crash reporters, setup and prerequisite installers), shows one branch per program on the left, and marks problems in red. Use this for games that silently do nothing when started from Steam. It reads Steam on the running Windows only (not in WinPE). Programs whose DLLs can't be seen (packed programs such as anti-cheat, some .NET programs) are marked as such instead of being reported as fine.

### When you're done with it

Dll-match needs no installation and writes nothing to the registry. The window leaves no files behind unless you click "Save results…". To remove it: if you connected an AI assistant, click "Remove" in Help → Use with AI assistants first, then delete the folder. If you connected Claude Desktop or Codex, a `.dll-match.bak` (the original from before Dll-match first changed it) stays in their settings folder; delete it once everything works. Results from `--check` on the command line are in `dll-match-results` next to the tool and can simply be deleted.

### What it checks

- Looks up every DLL in Windows' search order (API sets, KnownDLLs, program folder, system folders, Windows folder, PATH), including delay-loaded DLLs.
- 32-bit programs on 64-bit Windows are checked against SysWOW64, with file system redirection.
- DLLs that ship with the program are followed to the DLLs they need.
- Compares bitness: a 32-bit program with a 64-bit DLL (or the other way round) is the most common cause of 0xc000007b.
- Suggests fixes for common missing files: Visual C++ 2010-2022 runtimes, legacy DirectX 9 components (d3dx9_43.dll and the like), the Universal C Runtime, and debug runtimes.
- For DLLs not made by Microsoft: shows the company and product names written in the file and which program needs it; gives "verify game files" steps when the program is in a Steam or Epic game folder; suggests fixes for NVIDIA PhysX, OpenAL and graphics-driver components (nvcuda, nvapi, vulkan-1, OpenCL); and warns against downloading single files from "DLL download" websites.

Not visible to this check (also listed in each report): components loaded at run time, DLLs that are too old ("procedure entry point not found", 0xc0000139), side-by-side assembly versions, and the .NET libraries a .NET program uses.

### Command line

```
dll-match.exe --check <program> [--windows <drive or Windows folder>] [--out <folder>]
```

No window; prints one line of JSON and saves results to `--out` (default: `dll-match-results` next to the tool). Exit codes: 0 no problems found, 1 problems found, 2 not completed (couldn't check, couldn't save, or the program's DLLs aren't visible).

```
dll-match.exe --list-steam
dll-match.exe --check-steam <game name or appid> [--out <folder>]
```

`--list-steam` lists the Steam games on this PC; `--check-steam` checks every program in that game's folder, saves one report each and prints one line of JSON (`game`, `programs_checked`, `programs_with_problems`, `programs[]`). This is a GUI program: in cmd use `start /wait` to get the exit code; in PowerShell use `Start-Process -Wait -PassThru`.

Use `--windows` to check against another Windows installation, such as another disk attached to this PC (`--windows E:`). Use `--lang en` or `--lang zh` to choose the language of the text.

### AI agents (MCP)

In the window, Help → Use with AI assistants finds Claude Desktop, Claude Code and Codex on this PC; click "Connect" next to an installed one and it's set up, or "Remove" to take it out. Before it first changes the Claude Desktop or Codex settings file, it keeps the original next to it (the file name plus `.dll-match.bak`, never overwritten); Claude Code is changed through its own `claude mcp` command. Settings it can't read (not UTF-8, broken, or an unrecognized form) are left alone. Claude Desktop must be quit completely before connecting or removing (it overwrites the change while open); Claude Code and Codex just need a restart afterwards. The Microsoft Store version of Claude Desktop keeps its settings under `%LOCALAPPDATA%\Claude-Data\` rather than the documented `%APPDATA%\Claude\`; both are checked. To set it up yourself, see below or click "Advanced: manual setup…" in that window.

`dll-match.exe --mcp` runs an MCP server over stdio with three read-only tools:

- `check_program`: checks one program. Arguments: `path` (required, full path) and `windows` (optional, same as `--windows`).
- `list_steam_games`: lists the Steam games installed on this PC (appid, name, folder).
- `check_steam_game`: argument `game` (part of the name, or the appid); checks every program in that game's folder. Returns `game`, `programs_checked`, `programs_with_problems`, `programs[]` (each: `program`, `machine_text`, `problem_count`, `imports_empty`, plus `problems` and `minor` when present) and `not_checked` (once); when too long, `truncated` says how many programs were left out.
- `check_program` returns the same JSON as the saved report, except that `dlls` lists only DLLs with problems (plus Visual C++ 2005/2008 side-by-side DLLs, which can't be verified); healthy DLLs are only counted (`dlls_not_listed`) so they don't flood the agent's context.
- Supports the current MCP revision (2026-07-28, `server/discover`) and earlier ones (the `initialize` handshake of 2025-11-25 and before).

Claude Code:

```
claude mcp add --scope user dll-match -- "C:\Tools\dll-match\dll-match.exe" --mcp
```

In PowerShell, quote the separator as `'--'` so PowerShell passes it through.

Codex (OpenAI; the CLI and the VS Code extension share settings):

```
codex mcp add dll-match -- "C:\Tools\dll-match\dll-match.exe" --mcp
```

In PowerShell, quote the separator as `'--'` here too. Or instead add the following at the end of `%USERPROFILE%\.codex\config.toml` (`~/.codex/config.toml` in the official docs); use either this or the command above, not both, because a duplicate entry stops Codex from reading its settings:

```toml
[mcp_servers.dll-match]
command = "C:\\Tools\\dll-match\\dll-match.exe"
args = ["--mcp"]
```

Check with `codex mcp list`. Based on [OpenAI's Codex MCP documentation](https://developers.openai.com/codex/mcp).

Other MCP clients (such as Claude Desktop): add this to the client's MCP server configuration:

```json
{
  "mcpServers": {
    "dll-match": {
      "command": "C:\\Tools\\dll-match\\dll-match.exe",
      "args": ["--mcp"]
    }
  }
}
```

### JSON fields

`schema` is `dll-match.report/1`. Main fields:

- `time`: local time of the PC running the check (in WinPE the time zone is often wrong, so it may be off by hours).
- `mode`: `live` (the running Windows) or `offline` (another Windows).
- `program`: `path`, `machine` (PE machine code), `machine_text`, `dotnet`, `anycpu`, `error`, `company`, `product` (as written in the file), `store` (`steam`, `epic` or empty), `imports_empty` (the program's DLLs aren't visible: packed or .NET; don't treat it as fine).
- `problems`, `minor`: `[{ code, text }]`, most severe first; `minor` holds delay-loaded DLLs that only fail when that feature is used. Codes: `PROGRAM_SHORTCUT`, `PROGRAM_UNREADABLE`, `PROGRAM_BAD`, `PROGRAM_DAMAGED`, `PROGRAM_64_ON_32`, `PROGRAM_ARCH`, `DLL_WRONG_ARCH`, `DLL_BAD_FILE`, `DLL_MISSING`, `DLL_UNREADABLE`.
- `dlls`: `[{ name, by, delay, status, path, place, machine, machine_text, note, company, product, extra }]` (`company` and `product` only for problem DLLs whose file could be read; `extra` is the additional advice for DLLs not made by Microsoft); `status` is one of `ok`, `missing`, `wrong_arch`, `bad_file`, `unreadable`, `api_set`, `sxs`.
- `not_checked`: what this check can't see.
- `lang`: language of the text fields (`zh` or `en`); codes such as `code` and `status` are language-neutral.

### Building from source

Requires Windows and Rust (MSVC toolchain).

```
cargo build --release
cargo test
```

The executable is `target\release\dll-match.exe`. The C runtime is linked statically, so the exe needs no VC++ redistributable.

### Acknowledgements

The list of checks was informed by [Dependencies](https://github.com/lucasg/Dependencies) (lucasg, MIT License). Dll-match's code was written independently and does not use Dependencies' source code. The DLL search order and PE format follow Microsoft's public documentation, cited in the source comments.

### License

The code is licensed under the [MIT License](LICENSE). The names "元新電腦", "Yuanxintec" and "對號 Dll-match", the eagle logo and the image files in `app/assets` (program icon and window banner) are not covered by the MIT License; see [TRADEMARKS.md](TRADEMARKS.md). Third-party components and their licenses are listed in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt). The released exe has Microsoft's C runtime statically linked into it; that part belongs to Microsoft, is not covered by the MIT License, and its terms are in the same file.

This tool is not affiliated with or endorsed by Microsoft. Microsoft, Windows, Visual C++, Visual Studio, DirectX and .NET are trademarks of Microsoft. Snapdragon is a trademark of Qualcomm.
