# 名稱與 LOGO（Names and logo）

本專案的程式碼採 MIT 授權（見 [LICENSE](LICENSE)）。下列項目不在 MIT 授權範圍內，權利屬於元新電腦 Yuanxintec（圖檔所在的資料夾另有 [app/assets/LICENSE](app/assets/LICENSE)）：

- 名稱「元新電腦」「Yuanxintec」「對號 Dll-match」
- 元新電腦的鷹形 LOGO 與「元新電腦」字形
- 圖檔 `app/assets/app.ico`、`app/assets/header.bmp`，以及編譯時嵌進 exe 的同一份圖
- 說明用的截圖（`docs/screenshots/`）裡出現的上述名稱和 LOGO

可以：原封不動轉發本專案的原始碼、官方發行的 exe，或用沒改過的原始碼自己編出來的 exe；在文章、評測、教學裡提到本工具的名稱。

請不要：在你修改過的版本使用上述名稱、LOGO 或圖檔，讓人以為那是元新電腦做的或認可的。要發布修改版，請換掉 `app/assets/` 裡的兩個圖檔、改用你自己的名稱，並拿掉 `core/src/gui.rs` 裡的元新電腦店家資訊（`shop_info`、`SHOP_URL`）和「元新電腦官網」選單。

---

The code in this project is licensed under the MIT License (see [LICENSE](LICENSE)). The following are not covered by the MIT License; their rights belong to 元新電腦 Yuanxintec (the image folder also has its own [app/assets/LICENSE](app/assets/LICENSE)):

- The names "元新電腦", "Yuanxintec" and "對號 Dll-match"
- The 元新電腦 eagle logo and the "元新電腦" lettering
- The image files `app/assets/app.ico` and `app/assets/header.bmp`, and the copies embedded in the exe at build time
- The names and logo above as they appear in the documentation screenshots (`docs/screenshots/`)

You may redistribute, unmodified, this project's source code, the official exe, or an exe you built yourself from the unmodified source, and mention the tool by name in articles, reviews and tutorials.

Please do not use these names, the logo or the image files in a modified version in a way that suggests 元新電腦 made or endorses it. If you publish a modified version, replace the two image files in `app/assets/`, use your own name, and remove the 元新電腦 shop details (`shop_info`, `SHOP_URL`) and the website menu item from `core/src/gui.rs`.
