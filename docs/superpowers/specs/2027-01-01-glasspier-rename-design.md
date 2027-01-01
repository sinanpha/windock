# Đổi tên WinDock thành Glasspier

Ngày: 2027-01-01. Trạng thái: chờ duyệt.

## Vì sao

GitHub có 111 kho mang chữ "windock", nhiều kho cũng là Dock cho Windows, và còn một phần mềm
WinDock khác từ thời Windows XP. Người tìm không ra dự án này. "Glasspier" (bến tàu bằng kính)
chưa có kho, tài khoản GitHub hay tên miền `.com` / `.app` / `.dev` nào dùng khi kiểm tra.

## Mục tiêu

- Mọi thứ người dùng nhìn thấy đều là Glasspier.
- Người đang dùng WinDock cài đè là xong: giữ cài đặt, giữ cách tự khởi động, không còn hai bản.
- Từ khóa vẫn có ở nơi máy tìm kiếm đọc: "Glasspier: a macOS-style Dock and Menu Bar for Windows 11".

## Không làm

- Không thêm tính năng khác trong lần đổi này.
- Không sửa lịch sử git, các bản phát hành cũ, các tài liệu cũ trong `docs/superpowers`.
- Không tạo lại kho tên `windock` (GitHub sẽ ngừng chuyển hướng link cũ).

## Các cách đã cân nhắc

1. **Đổi hết phần nhìn thấy, tự chuyển dữ liệu một lần, giữ tên ngầm (chọn).** Tên lớp cửa sổ
   `WinDock.*` và khóa `Local\WinDock.SingleInstance` giữ nguyên: không ai thấy, và nhờ vậy bản mới
   nhận ra và tắt được bản cũ đang chạy.
2. Chỉ đổi tên kho, README và giao diện. Nhanh hơn, nhưng Task Manager, thư mục cài và tệp tải về vẫn
   là WinDock.
3. Ứng dụng mới hoàn toàn, cài song song. Hai bản sẽ cùng giành thanh taskbar, và mất cài đặt cũ.

## Thiết kế

| Chỗ | Cũ | Mới | Người đang dùng |
|---|---|---|---|
| Chương trình | `windock.exe` | `glasspier.exe` | bộ cài tắt bản cũ, chép bản mới, xóa `windock.exe` |
| Cài đặt | `%APPDATA%\WinDock` | `%APPDATA%\Glasspier` | lần chạy đầu **sao chép** sang; thư mục cũ để nguyên để còn quay về được |
| Nhật ký | `windock.log` | `glasspier.log` | bắt đầu tệp mới |
| Khởi động thường | giá trị `WinDock` trong khóa Run | `Glasspier` | chuyển sang, trỏ vào bản mới |
| Khởi động quyền quản trị | tác vụ `WinDock` | tác vụ `Glasspier` | xem bên dưới |
| Lối tắt Start | `WinDock.lnk` | `Glasspier.lnk` | tạo cái mới, xóa cái cũ |
| Bộ cài | `WinDock-Setup-x.exe` | `Glasspier-Setup-x.exe` | **giữ nguyên AppId**, nên là cập nhật chứ không phải cài thêm; thư mục cài cũ được dùng tiếp |
| Gỡ cài đặt | | | dọn cả tên cũ lẫn tên mới; chỉ xóa cài đặt khi người dùng đồng ý |

**Tác vụ quyền quản trị.** Tác vụ cũ trỏ vào `windock.exe`. Nếu chỉ đổi tên tệp, lần đăng nhập sau
sẽ không có Dock.
- Bộ cài thấy tác vụ cũ trỏ vào bản của mình thì xin quyền quản trị một lần để trỏ sang
  `glasspier.exe`. Người dùng từ chối thì đặt khởi động thường, không để mất tự khởi động.
- Chương trình khi chạy bằng quyền quản trị tự tạo tác vụ `Glasspier` rồi mới xóa tác vụ `WinDock`.
  Tạo không được thì giữ cái cũ.

**Ghim hồ sơ trình duyệt.** Lối tắt của chúng nằm trong `%APPDATA%\WinDock\Pins`, và `config.toml` ghi
đường dẫn đầy đủ. Khi sao chép phải sửa các đường dẫn đó sang thư mục mới, nếu không ghim sẽ hỏng khi
thư mục cũ bị xóa. `window_state.toml` và `taskbar_state.txt` (để trả lại taskbar gốc) cũng chép theo.

**Nguyên tắc chuyển:** chỉ chuyển khi chỗ mới chưa có gì; làm lại lần hai không đổi gì thêm; lỗi ở
đâu thì giữ nguyên bản cũ ở đó. Cài đặt đọc không được thì không ghi đè, như hiện nay.

**Giao diện và tài liệu:** chuỗi trong 4 ngôn ngữ, tên trên Menu Bar và trang Cài đặt, README Anh và
Việt (dòng đầu ghi "formerly WinDock"), các ảnh, `Cargo.toml`.

**Logo:** logo hiện nay là chữ W, không còn hợp. Vẽ vài phương án mới cho người dùng chọn.

## Thứ tự làm

1. Viết test cho phần chuyển dữ liệu (đỏ trước), rồi viết phần chuyển. Test dùng thư mục, khóa
   registry và tên tác vụ thử, không đụng vào cài đặt thật.
2. Đổi tên trong mã, giao diện, bộ cài, README.
3. Logo: đưa phương án, chờ chọn, vẽ lại ảnh.
4. Thử trên máy này: sao lưu cài đặt, thay bản chạy (hỏi trước), kiểm tra cài đè 0.1.7 giữ đủ cài đặt
   và tự khởi động, kiểm tra gỡ cài đặt.
5. Đổi tên kho trên GitHub, mô tả, chủ đề, ảnh xem trước (hỏi trước). Cập nhật `git remote`.
6. Phát hành 0.2.0 với tên mới (hỏi trước).

Thư mục `D:\Code\windock` trên máy giữ nguyên.

## Người dùng cần tự làm

- Đăng ký tên miền và tên tài khoản GitHub `glasspier` nếu muốn giữ chỗ.
- Tra nhãn hiệu chính thức nếu định dùng vào việc kinh doanh.
