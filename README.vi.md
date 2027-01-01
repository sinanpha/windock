# Glasspier: Dock và Menu Bar kiểu macOS cho Windows 11

[English](README.md) · **Tiếng Việt** · [⬇ Tải về](https://github.com/sinanpha/glasspier/releases/latest)

![Glasspier trên Windows 11: Dock, Menu Bar, bảng điều khiển và cửa sổ cài đặt](docs/images/hero-vi.jpg)

![Dock phóng to icon dưới con trỏ chuột](docs/images/dock.webp)

**Nhìn như Dock, dùng như taskbar Windows.** Rê chuột lên app để xem trước từng cửa sổ, chuột phải để mở lại tệp vừa dùng, số tin chưa đọc và tiến trình tải hiện ngay trên icon. Icon khay hệ thống cũng có đủ trên Menu Bar.

<table>
<tr>
<td width="50%"><img src="docs/images/preview-vi.jpg" alt="Xem trước các cửa sổ của app ngay trên Dock, như taskbar Windows 11"></td>
<td width="50%"><img src="docs/images/menu-vi.jpg" alt="Menu chuột phải có tệp gần đây; badge và tiến trình tải trên icon"></td>
</tr>
<tr>
<td colspan="2"><img src="docs/images/tray-vi.jpg" alt="Icon khay hệ thống trên Menu Bar, ngăn icon ẩn đang mở, như taskbar Windows 11"></td>
</tr>
<tr>
<td width="50%"><img src="docs/images/controls-vi.jpg" alt="Bảng điều khiển: Wi-Fi, Bluetooth, nhạc, độ sáng, âm thanh"></td>
<td width="50%"><img src="docs/images/notices-vi.jpg" alt="Thông báo gom theo app và lịch"></td>
</tr>
<tr>
<td><img src="docs/images/wireless-vi.jpg" alt="Nhập mật khẩu Wi-Fi và nối tai nghe Bluetooth"></td>
<td><img src="docs/images/sound-vi.jpg" alt="Âm lượng từng app, thiết bị phát và thời gian pin"></td>
</tr>
</table>

![Bảng điều khiển bằng bốn ngôn ngữ](docs/images/languages-vi.jpg)

**Giao diện kiểu macOS, cách dùng của Windows.** Taskbar tách thành Dock ở dưới và Menu Bar ở trên, có bảng kính cho Wi-Fi, Bluetooth, âm thanh và thông báo. Menu Start vẫn là của Windows 11; muốn dùng lại Quick Settings và Notification Center của Windows thì chỉ cần tắt một nút.

Dock + Menu Bar kiểu macOS cho Windows 11, miễn phí, mã nguồn mở, viết hoàn toàn bằng Rust (Win32 API qua crate `windows`, vẽ hình bằng `tiny-skia`, vẽ chữ bằng DirectWrite với Segoe UI Variable và Segoe Fluent Icons). Không dùng WebView hay Electron, file exe khoảng 3 MB, chạy tốn khoảng 20 MB RAM. Giao diện có 4 ngôn ngữ: English, Tiếng Việt, 中文 (简体), 한국어 (mặc định tiếng Anh; đổi ở Cài đặt › Tổng quan › Ngôn ngữ, chọn *Theo Windows* để theo ngôn ngữ của Windows).

## Cài đặt

1. Tải **`Glasspier-Setup-0.2.0.exe`** ở [bản phát hành mới nhất](https://github.com/sinanpha/glasspier/releases/latest).
2. Chạy file cài. Glasspier cài cho tài khoản của bạn, không cần quyền quản trị, vào `%LOCALAPPDATA%\Programs\Glasspier`.
3. Không muốn cài: tải **`Glasspier-0.2.0-portable-x64.zip`**, giải nén rồi chạy `glasspier.exe`.

**Đang dùng WinDock?** Glasspier là tên mới của WinDock (từ bản 0.2.0). Chạy file cài Glasspier là xong: nó thay WinDock và giữ nguyên cài đặt, app đã ghim, cách khởi động cùng Windows.

Yêu cầu Windows 11 64-bit. File cài chưa được ký số nên SmartScreen có thể cảnh báo: bấm *More info › Run anyway*. Gỡ cài đặt ở *Settings › Apps › Installed apps › Glasspier*: taskbar Windows trở lại, bạn chọn giữ hoặc xoá cài đặt.

| Vị trí | Nội dung |
|---|---|
| **Dưới (Dock)** | Các app ghim trên taskbar cũ, app đang chạy (ngăn cách bằng vạch dọc), phóng to khi rê chuột, nhãn tên app, chấm báo app đang chạy, icon nảy khi mở app, **badge tin nhắn mới**, **xem trước cửa sổ**, **kéo thả để sắp xếp**, **mỗi tài khoản Chrome / Edge một icon** |
| **Trên (Menu Bar)** | Logo Windows (mở Start), tên app đang dùng + tiêu đề cửa sổ, **toàn bộ icon khay hệ thống** (Zalo, Teams, Unikey, Drive…), pin, Wi-Fi, nút trạng thái, ngày giờ |

Khi Glasspier chạy, taskbar gốc bị ẩn. Thoát Glasspier thì taskbar trở lại như cũ.

## Tự build

```powershell
cargo build --release
.\target\release\glasspier.exe
```

Các tham số:

| Lệnh | Tác dụng |
|---|---|
| `glasspier.exe` | Chạy bình thường (nếu đang chạy rồi thì mở cửa sổ Cài đặt) |
| `glasspier.exe --settings` | Mở cửa sổ Cài đặt |
| `glasspier.exe --keep-taskbar` | Chạy nhưng không ẩn taskbar gốc |
| `glasspier.exe --quit` | Thoát bản đang chạy (khôi phục taskbar) |
| `glasspier.exe --restore-taskbar` | Cứu hộ: hiện lại taskbar nếu Glasspier bị tắt đột ngột |

## Thao tác

**Dock**
- Click trái: mở app, hoặc chuyển sang cửa sổ của app. Click vào app đang ở trước thì thu nhỏ nó; nếu app có nhiều cửa sổ thì chuyển lần lượt giữa các cửa sổ.
- Rê chuột lên icon của app đang chạy: hiện **ảnh xem trước trực tiếp** từng cửa sổ (như taskbar Windows). Click ảnh để chuyển tới cửa sổ đó, nút ✕ (hoặc click giữa) để đóng.
- **Kéo icon** sang trái/phải để đổi chỗ. Kéo một app đang chạy vào nhóm đã ghim để ghim nó đúng vị trí đó. Kéo icon đã ghim lên cao khỏi dock rồi thả để bỏ ghim.
- **Thả file lên icon** để mở bằng app đó (thả lên "Alpha - Chrome" thì mở trong tài khoản Alpha; app Store mở qua `IApplicationActivationManager`). Thả lên File Explorer thì mở thư mục chứa file. **Kéo file, ảnh, chữ… từ bất kỳ app nào và giữ trên icon của app đang chạy khoảng nửa giây thì cửa sổ app đó nổi lên** (như taskbar Windows), rồi kéo tiếp vào cửa sổ để thả: ảnh vào Photoshop, file vào Google Drive trên trình duyệt, file đính kèm vào Outlook… App có nhiều cửa sổ thì hiện ảnh xem trước các cửa sổ, giữ trên ảnh nào một chút thì cửa sổ đó nổi lên (như taskbar). Ngoài trường hợp này, ảnh xem trước không hiện trong lúc kéo để khỏi che cửa sổ cần thả. Thả thẳng lên icon (mở bằng app, ghim, thùng rác) cũng được, kể cả khi Glasspier chạy quyền quản trị: lúc đó Windows chặn kiểu kéo thả OLE nên dock nhận file theo kiểu cũ (`WM_DROPFILES`), chỉ không hiện dòng chữ gợi ý (*Mở bằng…*) trong lúc kéo. App đóng gói (Notepad, Outlook mới…) được mở file như menu *Open with* của Explorer, qua một bản Glasspier quyền thường vì Windows không cho process quyền quản trị kích hoạt các app này. Thả file .exe / .lnk vào khe giữa các icon thì ghim nó đúng chỗ đó.
- **Nút Start** (logo Windows) ở đầu dock: bấm mở Start, chuột phải mở menu Win+X.
- **Thùng rác** ở cuối dock: bấm để mở, chuột phải để *Dọn sạch thùng rác* (Windows hỏi lại trước khi xoá), thả file lên để chuyển vào thùng rác (khôi phục được). Icon đổi theo trạng thái rỗng / có rác; trạng thái được kiểm tra ở luồng nền 3 giây một lần vì lệnh hỏi của Windows mất khoảng nửa giây.
- Click giữa: mở cửa sổ mới.
- Click phải lên icon: danh sách cửa sổ, *Mở cửa sổ mới*, *Chạy với quyền quản trị*, *Mở vị trí file*, *Giữ trong Dock / Bỏ khỏi Dock*, *Thoát*. Với Chrome / Edge / Brave có nhiều tài khoản: *Mở … với tài khoản* và *Ghim tài khoản vào Dock*.
- Click phải vào nền dock: Task Manager, Cài đặt Glasspier, khởi động lại, chạy lại với quyền quản trị, thoát.

**Menu bar**
- Logo ⊞: mở Start. Tên app: mở menu hệ thống của cửa sổ (Alt+Space).
- Icon khay: click trái/phải giống như trên taskbar. Rê chuột lên icon để xem tooltip.
- Pin / Wi-Fi / nút trạng thái (hai công tắc): mở bảng tương ứng. Lăn chuột trên nút trạng thái để chỉnh âm lượng.
- **Bảng kiểu macOS** (mặc định bật; muốn dùng lại bảng của Windows thì tắt bằng chuột phải lên thanh hoặc Cài đặt > Menu bar): nút trạng thái, Wi-Fi, pin và đồng hồ mở bảng kính ngay dưới thanh, gồm Wi-Fi, Bluetooth, nhạc đang phát, Không làm phiền, nền tối, ánh sáng đêm, máy bay, độ sáng, âm thanh theo đầu ra và từng ứng dụng, thông báo Windows và lịch.
- Đồng hồ: mở thông báo và lịch.
- Click phải vào chỗ trống: cùng menu như nền dock.
- Dock và menu bar tự ẩn khi có app toàn màn hình (video, game, trình chiếu) và khi máy bị khoá.

## Báo tin nhắn mới và tiến trình

- **Badge**: số tin chưa đọc mà Zalo, Telegram, Teams… gắn lên nút taskbar (`ITaskbarList3::SetOverlayIcon`) hiện ở góc trên bên phải icon dock. Glasspier gắn thuộc tính `TaskbandHWND` vào cửa sổ `Shell_TrayWnd` của mình nên Windows gửi các lời gọi này cho Glasspier (`WM_USER+79`), rồi Glasspier chuyển tiếp cho Explorer.
- **App gọi bạn** (nháy nút taskbar, `FlashWindowEx`): icon nảy 3 lần và chấm dưới icon chuyển **màu cam** cho tới khi bạn mở cửa sổ đó. Glasspier nhận tin này qua shell hook (`HSHELL_FLASH`).
- **Thanh tiến trình**: khi app báo tiến trình cho taskbar (`ITaskbarList3::SetProgressValue` / `SetProgressState`: Chrome, Edge tải file, copy file, trình cài đặt…), đáy icon dock hiện một thanh nhỏ: xanh khi đang chạy, vàng khi tạm dừng, đỏ khi lỗi, một đoạn chạy qua lại khi chưa biết còn bao lâu. Giá trị tới Glasspier theo thang 0..65534 (`WM_USER+64`), trạng thái qua `WM_USER+65`.
- Badge mà app đã gắn *trước khi* Glasspier chạy chỉ hiện khi app cập nhật lại (có tin mới hoặc bạn đọc tin): Glasspier có xin các cửa sổ gửi lại (`TaskbarButtonCreated`) nhưng Zalo, Telegram không gửi.

## Nhiều màn hình

- Mỗi màn hình có dock và menu bar riêng. Dock của màn hình nào hiện các app đã ghim và các app có cửa sổ trên màn hình đó (kéo cửa sổ sang màn hình khác thì icon chuyển theo). Menu bar nào cũng có đủ icon khay, pin, Wi-Fi, nút trạng thái, đồng hồ.
- Cài đặt › *Nhiều màn hình*: tắt *Dock và menu bar trên mọi màn hình* để chỉ dùng màn hình chính; bật *Mỗi dock hiện app của mọi màn hình* để dock nào cũng đủ app (như mặc định của taskbar Windows). Đổi hai mục này thì Glasspier tự khởi động lại.
- Cắm / rút màn hình: Glasspier tự dựng lại các thanh. Khung xem trước và tooltip hiện đúng màn hình của icon.

## Chrome nhiều tài khoản

Mỗi tài khoản (profile) Chrome / Edge / Brave là một icon riêng trên dock, có avatar, giống taskbar Windows. Cửa sổ của tài khoản nào nằm dưới icon của tài khoản đó.
Để ghim: click phải icon Chrome › *Ghim tài khoản vào Dock* › chọn tài khoản; hoặc mở cửa sổ của tài khoản đó rồi *Giữ trong Dock*. Glasspier tạo shortcut cho tài khoản trong `%APPDATA%\Glasspier\Pins\` (có `--profile-directory` và đúng AppUserModelID), và xoá shortcut đó khi bỏ ghim.

## App chạy quyền quản trị (PowerToys…)

- Cửa sổ của app chạy quyền admin giờ mở lại / thu nhỏ / đóng được từ dock (Glasspier gửi `WM_SYSCOMMAND` như taskbar, thay vì `ShowWindow` bị Windows chặn).
- Icon khay của các app này: lúc khởi động Glasspier phát `TaskbarCreated` (2 lần, cách nhau 3 giây) để mọi app, kể cả PowerToys, đăng ký lại icon. Nếu icon của một app quyền admin vẫn không hiện (Windows có thể chặn tín hiệu từ chương trình thường tới app quyền admin), dùng **Chạy lại với quyền quản trị** (menu chuột phải hoặc Cài đặt), hoặc chọn *Khởi động cùng Windows, quyền quản trị*.
- Khi Glasspier chạy quyền admin, app mở từ dock vẫn chạy **quyền thường**: Glasspier nhờ Explorer mở app (`IShellDispatch2::ShellExecute` qua cửa sổ desktop). Riêng *Chạy với quyền quản trị* thì mở quyền admin.

## Cửa sổ Glasspier (kiểu Task Manager)

Click phải nền dock › *Mở Glasspier…* (hoặc `glasspier.exe --settings`). Giao diện theo Task Manager của Windows 11:
- Thanh tiêu đề 48 px tự vẽ (nút thu nhỏ / phóng to / đóng vẫn do Windows vẽ, có Snap Layouts) với **ô tìm cài đặt** ở giữa: Ctrl+F để vào ô, gõ không dấu vẫn ra (“man hinh” tìm được “Màn hình”), Enter mở trang của kết quả đầu, Esc xoá tìm kiếm và quay lại trang cũ.
- Thanh bên có nút ☰ thu gọn chỉ còn icon (tự thu gọn khi cửa sổ hẹp hơn 860 px; rê chuột vào icon để thấy tên).
- Mỗi trang có thanh tiêu đề cố định (tên trang + nút thao tác), thẻ cài đặt và nút gạt / thanh trượt theo kích thước WinUI 3; App đã ghim và icon khay hiển thị dạng bảng như Task Manager.
- Menu chuột phải của Dock, Menu bar và ngăn khay dùng chung bộ màu Windows 11 (`theme.rs`): nền #2C2C2C trên Acrylic, chữ 14 px, dòng 32 px, không tô đỏ mục nào; cửa sổ trong menu của một app hiện bằng icon của app.
- Icon Glasspier (exe, Start Menu, thanh tiêu đề, khay) vẽ từ một nguồn duy nhất `icon_art.rs`; `cargo run --example icon_preview` xuất ảnh xem trước ra `target/icon_preview/`.

Mọi thay đổi cài đặt áp dụng ngay, không cần khởi động lại:
- Dock: cỡ icon, khoảng cách giữa các icon, bật/tắt phóng to (tắt thì chỉ làm sáng icon như Windows 11), nút Start, thùng rác, độ đậm nền, xem trước cửa sổ, hiện app đang chạy.
- Menu bar: chiều cao, độ đậm nền, icon khay, định dạng ngày / giờ.
- Hệ thống: khởi động cùng Windows (thường qua `HKCU\…\Run`, hoặc quyền quản trị qua Task Scheduler, không bị giới hạn thời gian chạy / pin), chạy lại với quyền quản trị, ẩn taskbar, giữ chỗ màn hình.
- Bật/tắt từng icon khay; sắp xếp / bỏ app đã ghim.

File cấu hình `%APPDATA%\Glasspier\config.toml` (tạo ở lần chạy đầu, danh sách `pinned` lấy từ taskbar):

```toml
hide_taskbar = true        # ẩn taskbar gốc
tray_host = true           # đưa icon khay lên menu bar
icon_size = 48.0           # cỡ icon dock (px logic)
magnification = 1.75       # 1.0 = tắt phóng to
reserve_space = true       # cửa sổ phóng to không đè lên dock/menu bar
show_running = true        # hiện app đang chạy nhưng không ghim
window_previews = true     # rê chuột lên icon để xem trước cửa sổ
dock_opacity = 175
menubar_height = 28.0
menubar_opacity = 185
language = "en"            # "en" (mặc định), "vi", "zh", "ko", "auto" (theo Windows)
date_format = "ddd d MMM"  # theo GetDateFormatEx
time_format = ""           # trống = theo hệ thống
tray_hidden = ["onedrive.exe"]   # ẩn icon khay của các exe này
pinned = ['C:\...\File Explorer.lnk', 'shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App']
```

## Cách hoạt động (tóm tắt kỹ thuật)

- **Vẽ**: dock và menu bar là cửa sổ `WS_EX_LAYERED`, vẽ bằng tiny-skia (RGBA premultiplied) rồi đẩy lên bằng `UpdateLayeredWindow`, nên có alpha theo từng pixel và bo góc mượt. Pixel trong suốt hoàn toàn thì chuột click xuyên qua. Khung xem trước và cửa sổ Cài đặt là cửa sổ thường (bo góc, viền tối của DWM), vẽ bằng tiny-skia rồi `SetDIBitsToDevice`.
- **Xem trước**: `DwmRegisterThumbnail` cho từng cửa sổ, nên ảnh là ảnh sống do DWM ghép, xem được cả app chạy quyền admin.
- **Icon app**: lấy bằng `IShellItemImageFactory`, ở hai cỡ (cỡ thường và cỡ phóng to) để icon luôn nét.
- **Ghép cửa sổ với icon**: theo AppUserModelID trước, rồi mới đến exe; nếu shortcut và cửa sổ đều có AppUserModelID mà khác nhau thì không ghép theo exe (để tài khoản Chrome khác, web app… không bị gộp). Cửa sổ File Explorer được gán `Microsoft.Windows.Explorer`; app Store / MSIX lấy AppUserModelID của gói (`GetApplicationUserModelId`) nên ghim bằng `shell:AppsFolder\…`, không hỏng khi app cập nhật.
- **Khay hệ thống**: Glasspier tạo một cửa sổ `Shell_TrayWnd` riêng, nằm trên cùng, để nhận `WM_COPYDATA` mà `Shell_NotifyIcon` gửi đi. Sau đó nó **chuyển tiếp nguyên văn** cho Explorer, nên Explorer vẫn hoạt động bình thường. Lúc khởi động, Glasspier phát `TaskbarCreated` để mọi app đăng ký lại icon. Click vào icon được gửi tới app y như Explorer làm (`NOTIFYICON_VERSION_4`, `NIN_SELECT`, `WM_CONTEXTMENU`).
- **Giữ chỗ màn hình**: dock và menu bar đăng ký làm AppBar (`SHAppBarMessage`).
- **Ẩn taskbar**: bật auto-hide rồi ẩn cửa sổ taskbar. Trạng thái gốc được lưu ở `%APPDATA%\Glasspier\taskbar_state.txt` để khôi phục được cả khi app bị crash.

| File | Vai trò |
|---|---|
| `main.rs` | Tham số dòng lệnh, chạy một bản, vòng lặp message, menu chung của Glasspier |
| `dock.rs` | Dock: bố cục, phóng to, kéo thả, menu chuột phải |
| `preview.rs` | Khung xem trước cửa sổ |
| `filedrop.rs` | Thả file lên dock (OLE `IDropTarget`), mở file bằng app |
| `trash.rs` | Thùng rác: trạng thái, icon, mở, dọn, chuyển file vào |
| `attention.rs` | Badge (overlay icon), trạng thái nháy và tiến trình của từng cửa sổ |
| `menubar.rs` | Menu bar |
| `tray.rs` | Nhận và chuyển tiếp icon khay, nhận badge (taskband) |
| `settings.rs` | Cửa sổ Cài đặt |
| `apps.rs` | Liệt kê cửa sổ, AppUserModelID, tên / icon app, ghép với app ghim |
| `browsers.rs` | Tài khoản Chrome / Edge / Brave, tạo shortcut ghim tài khoản |
| `elevation.rs` | Quyền quản trị, mở app bằng quyền thường, khởi động cùng Windows |
| `taskbar.rs` | Ẩn / khôi phục taskbar gốc |
| `gfx.rs`, `icons.rs`, `tooltip.rs`, `sysinfo.rs`, `util.rs` | Vẽ, icon, tooltip, pin/âm lượng/mạng, hàm Win32 dùng chung |
| `host.rs` | Chạy / tạm tắt (trả lại taskbar Windows), lệnh `--settings` / `--quit`, icon khay khi tạm tắt |
| `settings_frame.rs` | Hình học cửa sổ Glasspier: thanh tiêu đề, ô tìm kiếm, thanh bên (thuần, có test) |
| `search.rs` | Tìm kiếm không dấu và ô nhập một dòng |
| `theme.rs` | Bộ màu, cỡ chữ, bo góc Windows 11 dùng chung |
| `menu.rs` | Menu chuột phải kiểu Windows 11 |
| `tray_overflow.rs` | Ngăn khay thu gọn (⌄) dưới Menu bar |
| `explorer_tabs.rs` | Chế độ File Explorer một cửa sổ, gộp cửa sổ mới thành tab |
| `text.rs` | Vẽ chữ bằng DirectWrite (Segoe UI Variable, Segoe Fluent Icons) |
| `window_state.rs` | Nhớ trạng thái phóng to của app và vị trí cửa sổ Glasspier |
| `i18n.rs` | Bảng dịch 4 ngôn ngữ (khoá là chuỗi tiếng Việt), chọn ngôn ngữ theo Windows hoặc cài đặt |
| `icon_art.rs`, `app_icon.rs` | Icon Glasspier (một nguồn cho exe và app), shortcut Start Menu |

## Gỡ lỗi

`set GLASSPIER_DUMP=C:\tmp\frames` trước khi chạy để lưu mỗi khung hình ra PNG và ghi log các message khay vào `tray.log`.
`set GLASSPIER_FAKE_CURSOR=835,1722` để giả vị trí chuột cho dock (thử phóng to / xem trước mà không cần rê chuột).
Khi có `GLASSPIER_DUMP`, cửa sổ Glasspier (`Glasspier_Settings_<trang>.png`) và menu (`Glasspier_Menu.png`) cũng được lưu ảnh.
`cargo run --example overlay_test` mở một cửa sổ thử, gắn badge và nháy nó, để kiểm tra phần báo tin. Thêm `-- 10 progress` để nó báo tiến trình (đang chạy, tạm dừng, lỗi, không xác định, rồi chạy đầy trong 10 giây).

## Giới hạn hiện tại

- Không có thanh menu thật của app như macOS (Windows không có API chung cho việc này).
- Badge có sẵn từ trước khi Glasspier chạy chỉ hiện khi app cập nhật lại.
- Khi Glasspier chạy quyền quản trị, Windows chặn kéo thả file từ Explorer (quyền thường) vào dock.

## Giấy phép

MIT, xem [LICENSE](LICENSE).
