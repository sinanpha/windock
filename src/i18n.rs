//! User-interface language: English, Tiếng Việt, 中文 (简体), 한국어.
//!
//! Glasspier was written in Vietnamese: every string in the code is its Vietnamese text, passed
//! through [`tr`] (or [`trf`] with `{}` placeholders), which looks it up in [`TABLE`]. A test
//! checks that every string the code translates is in the table, with all four languages.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Vi,
    Zh,
    Ko,
}

impl Lang {
    pub const ALL: [Lang; 4] = [Lang::En, Lang::Vi, Lang::Zh, Lang::Ko];

    /// Column in [`TABLE`].
    fn column(self) -> usize {
        match self {
            Lang::Vi => 0,
            Lang::En => 1,
            Lang::Zh => 2,
            Lang::Ko => 3,
        }
    }

    fn from_column(c: u8) -> Option<Lang> {
        Lang::ALL.into_iter().find(|l| l.column() == c as usize)
    }

    /// The value stored in the config file (`language`).
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Vi => "vi",
            Lang::Zh => "zh",
            Lang::Ko => "ko",
        }
    }

    /// The language's own name, as a language menu shows it.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Vi => "Tiếng Việt",
            Lang::Zh => "中文 (简体)",
            Lang::Ko => "한국어",
        }
    }
}

/// The language for the `language` setting: one of the codes, or anything else ("auto")
/// for Windows' display language (`ui_lang`, a LANGID), English when Glasspier has none of it.
pub fn resolve(setting: &str, ui_lang: u16) -> Lang {
    match setting {
        "en" => Lang::En,
        "vi" => Lang::Vi,
        "zh" => Lang::Zh,
        "ko" => Lang::Ko,
        _ => match ui_lang & 0x3FF {
            0x2A => Lang::Vi,
            0x04 => Lang::Zh,
            0x12 => Lang::Ko,
            _ => Lang::En,
        },
    }
}

/// Windows' display language, as Glasspier would show it.
pub fn windows_lang() -> Lang {
    resolve("auto", unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() })
}

const UNSET: u8 = u8::MAX;
static CURRENT: AtomicU8 = AtomicU8::new(UNSET);

/// Use the `language` setting from now on (strings already shown stay as they are).
pub fn init(setting: &str) {
    let lang = resolve(setting, unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() });
    CURRENT.store(lang.column() as u8, Ordering::Relaxed);
}

pub fn current() -> Lang {
    match Lang::from_column(CURRENT.load(Ordering::Relaxed)) {
        Some(l) => l,
        // tests compare against the Vietnamese source text
        None if cfg!(test) => Lang::Vi,
        None => windows_lang(),
    }
}

fn index() -> &'static HashMap<&'static str, usize> {
    static INDEX: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    INDEX.get_or_init(|| TABLE.iter().enumerate().map(|(i, r)| (r[0], i)).collect())
}

/// `key` (Vietnamese source text) in `lang`; `key` itself when the table lacks it.
pub fn lookup(lang: Lang, key: &str) -> &str {
    match index().get(key) {
        Some(&i) => TABLE[i][lang.column()],
        None => key,
    }
}

/// The string in the current language.
pub fn tr(key: &'static str) -> &'static str {
    lookup(current(), key)
}

/// The string in the current language with its `{}` placeholders filled in order.
pub fn trf(key: &'static str, args: &[&dyn std::fmt::Display]) -> String {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    fill(tr(key), &args)
}

/// `template` with each `{}` replaced by the next of `args`.
pub fn fill(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    let mut args = args.iter();
    while let Some(i) = rest.find("{}") {
        out.push_str(&rest[..i]);
        out.push_str(args.next().copied().unwrap_or(""));
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}

/// Every string Glasspier shows: Tiếng Việt (the key), English, 中文 (简体), 한국어.
pub const TABLE: &[[&str; 4]] = &[
    ["File cấu hình có lỗi nên Glasspier tạm thời không dùng nó và sẽ không ghi đè file cho tới khi bạn sửa nó.\n\n{}\n\nLỗi: {}", "The settings file has an error, so Glasspier does without it for now and will not overwrite the file until you fix it.\n\n{}\n\nError: {}", "配置文件有错误，Glasspier 暂时不使用该文件，在你修复之前不会覆盖它。\n\n{}\n\n错误：{}", "설정 파일에 오류가 있어 Glasspier가 당분간 이 파일을 사용하지 않으며, 파일을 고칠 때까지 덮어쓰지 않습니다.\n\n{}\n\n오류: {}"],
    ["File trống hoặc bị mất phần cuối (không có mục pinned). Xóa file để bắt đầu lại từ đầu.", "The file is empty or its end is missing (there is no pinned entry). Delete the file to start afresh.", "文件为空或末尾缺失（没有 pinned 项）。删除该文件即可重新开始。", "파일이 비어 있거나 끝부분이 없습니다(pinned 항목 없음). 처음부터 다시 시작하려면 파일을 삭제하세요."],
    ["Không đọc được file cấu hình nên Glasspier tạm dùng cài đặt mặc định và sẽ không ghi đè file.\n\n{}\n\nLỗi: {}", "The settings file could not be read, so Glasspier is using the default settings for now and will not overwrite the file.\n\n{}\n\nError: {}", "无法读取配置文件，Glasspier 暂时使用默认设置，不会覆盖该文件。\n\n{}\n\n错误：{}", "설정 파일을 읽을 수 없어 Glasspier가 당분간 기본 설정을 사용하며, 파일을 덮어쓰지 않습니다.\n\n{}\n\n오류: {}"],
    ["Bỏ khỏi Dock", "Remove from Dock", "从程序坞移除", "Dock에서 제거"],
    ["Thùng rác", "Trash", "回收站", "휴지통"],
    ["Màn hình nền", "Desktop", "桌面", "바탕 화면"],
    ["Mở thùng rác", "Open Trash", "打开回收站", "휴지통 열기"],
    ["Dọn sạch thùng rác…", "Empty Trash…", "清空回收站…", "휴지통 비우기…"],
    ["Mở {} với tài khoản", "Open {} with profile", "使用账户打开 {}", "프로필로 {} 열기"],
    ["Ghim tài khoản vào Dock", "Pin profile to Dock", "将账户固定到程序坞", "프로필을 Dock에 고정"],
    ["Giữ trong Dock", "Keep in Dock", "在程序坞中保留", "Dock에 유지"],
    ["Kết thúc tác vụ", "End task", "结束任务", "작업 끝내기"],
    ["Đóng tất cả cửa sổ", "Close all windows", "关闭所有窗口", "모든 창 닫기"],
    ["Đóng cửa sổ", "Close window", "关闭窗口", "창 닫기"],
    ["Mở bằng %1", "Open with %1", "用 %1 打开", "%1(으)로 열기"],
    ["Mở trong %1", "Open in %1", "在 %1 中打开", "%1에서 열기"],
    ["Ghim vào %1", "Pin to %1", "固定到 %1", "%1에 고정"],
    ["Chuyển vào %1", "Move to %1", "移到 %1", "%1(으)로 이동"],
    ["Glasspier (Đang tạm tắt — bấm để mở)", "Glasspier (Paused — click to open)", "Glasspier（已暂停 — 点击打开）", "Glasspier (일시 중지됨 — 클릭하여 열기)"],
    ["Mở Glasspier", "Open Glasspier", "打开 Glasspier", "Glasspier 열기"],
    ["Bật lại Glasspier", "Resume Glasspier", "恢复 Glasspier", "Glasspier 다시 켜기"],
    ["Thoát hoàn toàn", "Quit completely", "完全退出", "완전히 종료"],
    ["Gần đây", "Recent", "最近", "최근 항목"],
    ["Thường dùng", "Frequent", "常用", "자주 사용"],
    ["Tác vụ", "Tasks", "任务", "작업"],
    ["Không tìm thấy “{}”.\n\nMục này có thể đã bị đổi tên, di chuyển hoặc xoá. Gỡ nó khỏi danh sách?", "Can't find “{}”.\n\nIt may have been renamed, moved or deleted. Remove it from the list?", "找不到“{}”。\n\n该项目可能已被重命名、移动或删除。要将其从列表中移除吗？", "“{}”을(를) 찾을 수 없습니다.\n\n이름이 바뀌었거나 이동 또는 삭제되었을 수 있습니다. 목록에서 제거할까요?"],
    ["Mở Glasspier…", "Open Glasspier…", "打开 Glasspier…", "Glasspier 열기…"],
    ["Tạm tắt về Taskbar Windows", "Pause (back to the Windows taskbar)", "暂停（恢复 Windows 任务栏）", "일시 중지 (Windows 작업 표시줄로)"],
    ["Khởi động lại Glasspier", "Restart Glasspier", "重启 Glasspier", "Glasspier 다시 시작"],
    ["Chạy lại với quyền quản trị", "Restart as administrator", "以管理员身份重新运行", "관리자 권한으로 다시 실행"],
    ["Task Manager", "Task Manager", "任务管理器", "작업 관리자"],
    ["Ngăn thu gọn ({} biểu tượng)", "Overflow ({} icons)", "溢出区（{} 个图标）", "숨겨진 아이콘 ({}개)"],
    ["Âm lượng: Tắt tiếng ({}%)", "Volume: Muted ({}%)", "音量：静音（{}%）", "볼륨: 음소거 ({}%)"],
    ["Âm lượng: {}%", "Volume: {}%", "音量：{}%", "볼륨: {}%"],
    ["Cuộn chuột để chỉnh", "Scroll to adjust", "滚动鼠标调节", "스크롤하여 조절"],
    ["Mạng: Wi-Fi", "Network: Wi-Fi", "网络：Wi-Fi", "네트워크: Wi-Fi"],
    ["Mạng: Ethernet", "Network: Ethernet", "网络：以太网", "네트워크: 이더넷"],
    ["Mạng: Không có kết nối", "Network: Not connected", "网络：未连接", "네트워크: 연결 안 됨"],
    ["Pin: {}% — Đang cắm sạc", "Battery: {}% — Plugged in", "电池：{}% — 已接通电源", "배터리: {}% — 전원 연결됨"],
    ["Pin: {}% — Còn khoảng {}", "Battery: {}% — About {} left", "电池：{}% — 约剩 {}", "배터리: {}% — 약 {} 남음"],
    ["Pin: {}% — Đang tính thời gian còn lại", "Battery: {}% — Working out the time left", "电池：{}% — 正在计算剩余时间", "배터리: {}% — 남은 시간 계산 중"],
    ["Âm lượng: Tắt tiếng", "Volume: Muted", "音量：静音", "볼륨: 음소거"],
    ["Thu nhỏ", "Minimize", "最小化", "최소화"],
    ["Thu gọn kích thước", "Restore down", "向下还原", "이전 크기로"],
    ["Phóng to", "Maximize", "最大化", "최대화"],
    ["Luôn trên cùng", "Always on top", "置顶", "항상 위"],
    ["Mở cài đặt Glasspier", "Open Glasspier settings", "打开 Glasspier 设置", "Glasspier 설정 열기"],
    ["Quản lý icon khay hệ thống…", "Manage tray icons…", "管理系统托盘图标…", "트레이 아이콘 관리…"],
    ["Khôi phục", "Restore", "还原", "복원"],
    ["Chuyển tới cửa sổ", "Switch to window", "切换到窗口", "창으로 전환"],
    ["Khởi động lại", "Restart", "重启", "다시 시작"],
    ["Tổng quan", "Overview", "概览", "개요"],
    ["Dock", "Dock", "程序坞", "Dock"],
    ["Menu bar", "Menu bar", "菜单栏", "메뉴 막대"],
    ["App đã ghim", "Pinned apps", "已固定的应用", "고정된 앱"],
    ["Màn hình", "Displays", "显示器", "디스플레이"],
    ["Trạng thái Glasspier, khởi động cùng Windows và tích hợp hệ thống", "Glasspier status, startup with Windows and system integration", "Glasspier 状态、开机启动和系统集成", "Glasspier 상태, Windows 시작 시 실행 및 시스템 통합"],
    ["Kích thước, hiệu ứng phóng to, nút Start, thùng rác và xem trước cửa sổ", "Size, magnification, Start button, Trash and window previews", "大小、放大效果、开始按钮、回收站和窗口预览", "크기, 확대 효과, 시작 단추, 휴지통 및 창 미리 보기"],
    ["Thanh trên cùng, định dạng ngày giờ và quản lý icon khay hệ thống", "Top bar, date and time format, and tray icons", "顶部栏、日期时间格式和系统托盘图标", "상단 바, 날짜/시간 형식 및 트레이 아이콘"],
    ["Sắp xếp ứng dụng đã ghim (cũng có thể kéo thả trực tiếp trên Dock)", "Arrange pinned apps (you can also drag them on the Dock)", "排列已固定的应用（也可以直接在程序坞上拖动）", "고정된 앱 정렬 (Dock에서 바로 끌어서 옮길 수도 있음)"],
    ["Màn hình đang kết nối và cách hiển thị trên nhiều màn hình", "Connected displays and multi-monitor behavior", "已连接的显示器及多显示器显示方式", "연결된 디스플레이 및 다중 모니터 표시 방식"],
    ["Theo Windows", "Windows default", "跟随 Windows", "Windows 기본값"],
    ["Theo Windows ({})", "Windows default ({})", "跟随 Windows（{}）", "Windows 기본값 ({})"],
    ["Không tự chạy khi mở máy", "Don't start with Windows", "开机时不自动启动", "Windows 시작 시 실행 안 함"],
    ["Tự chạy khi đăng nhập Windows (quyền thường)", "Start when you sign in to Windows (standard rights)", "登录 Windows 时启动（普通权限）", "Windows 로그인 시 실행 (일반 권한)"],
    ["Tự chạy quyền quản trị qua Task Scheduler, không hiện UAC", "Start as administrator via Task Scheduler, no UAC prompt", "通过任务计划程序以管理员身份启动，不弹出 UAC", "작업 스케줄러로 관리자 권한 실행, UAC 창 없음"],
    ["Ứng dụng Microsoft Store", "Microsoft Store app", "Microsoft Store 应用", "Microsoft Store 앱"],
    ["Tắt", "Off", "关", "끔"],
    ["Bật", "On", "开", "켬"],
    ["Kết quả cho “{}”", "Results for “{}”", "“{}”的搜索结果", "“{}” 검색 결과"],
    ["Tên", "Name", "名称", "이름"],
    ["Vị trí", "Location", "位置", "위치"],
    ["Tiến trình", "Process", "进程", "프로세스"],
    ["Hiển thị", "Show", "显示", "표시"],
    ["Không tìm thấy cài đặt nào cho “{}”", "No settings found for “{}”", "未找到与“{}”相关的设置", "“{}”에 대한 설정이 없습니다"],
    ["Kích thước & Giao diện", "Size & appearance", "大小与外观", "크기 및 모양"],
    ["Cỡ icon", "Icon size", "图标大小", "아이콘 크기"],
    ["Kích thước ô mặc định của mỗi biểu tượng trên Dock", "Default size of each icon slot on the Dock", "程序坞上每个图标格的默认大小", "Dock의 아이콘 칸 기본 크기"],
    ["Độ gọn icon trong ô", "Icon fill", "图标填充", "아이콘 채움"],
    ["Thu nhỏ hoặc phóng rộng biểu tượng bên trong ô mà vẫn giữ nguyên cỡ thanh Dock", "Shrink or enlarge icons inside their slots without changing the Dock's size", "缩放格内图标，程序坞大小不变", "Dock 크기는 그대로 두고 칸 안의 아이콘만 줄이거나 키웁니다"],
    ["Khoảng cách giữa các icon", "Icon spacing", "图标间距", "아이콘 간격"],
    ["Khoảng trống ngang giữa hai biểu tượng liền kề", "Horizontal gap between neighboring icons", "相邻图标之间的水平间距", "인접한 아이콘 사이의 가로 간격"],
    ["Độ đậm nền dock", "Dock background opacity", "程序坞背景不透明度", "Dock 배경 불투명도"],
    ["Điều chỉnh độ trong suốt của thanh nền Dock", "Adjust the transparency of the Dock's background", "调整程序坞背景的透明度", "Dock 배경의 투명도를 조절합니다"],
    ["Thành phần hiển thị", "Items", "显示项目", "표시 항목"],
    ["Nút Start", "Start button", "开始按钮", "시작 단추"],
    ["Logo Windows ở đầu dock: bấm mở Start, chuột phải mở menu Win+X", "Windows logo at the start of the Dock: click for Start, right-click for the Win+X menu", "程序坞开头的 Windows 徽标：单击打开“开始”，右键打开 Win+X 菜单", "Dock 맨 앞의 Windows 로고: 클릭하면 시작, 오른쪽 클릭하면 Win+X 메뉴"],
    ["Ở cuối dock: bấm để hiện desktop, bấm lần nữa để mở lại các cửa sổ", "At the end of the Dock: click to show the desktop, click again to bring the windows back", "位于程序坞末尾：单击显示桌面，再次单击恢复窗口", "Dock 끝: 클릭하면 바탕 화면 표시, 다시 클릭하면 창 복원"],
    ["Ở cuối dock: bấm để mở, kéo thả file vào để xóa", "At the end of the Dock: click to open, drop files on it to delete them", "位于程序坞末尾：单击打开，拖入文件即可删除", "Dock 끝: 클릭하면 열기, 파일을 끌어 놓으면 삭제"],
    ["Hiện ứng dụng đang chạy", "Show running apps", "显示正在运行的应用", "실행 중인 앱 표시"],
    ["Hiển thị thêm các cửa sổ đang mở chưa được ghim", "Also show open windows of apps that aren't pinned", "同时显示未固定应用的已打开窗口", "고정되지 않은 앱의 열린 창도 표시"],
    ["Hiệu ứng & Xem trước", "Effects & previews", "效果与预览", "효과 및 미리 보기"],
    ["Phóng to khi rê chuột", "Magnify on hover", "悬停时放大", "마우스를 올리면 확대"],
    ["Tắt để chỉ làm sáng ô icon gọn như taskbar Windows 11", "Turn off to only highlight the icon, like the Windows 11 taskbar", "关闭后仅高亮图标，类似 Windows 11 任务栏", "끄면 Windows 11 작업 표시줄처럼 아이콘만 강조"],
    ["Mức phóng to", "Magnification", "放大倍数", "확대 배율"],
    ["Tỉ lệ phóng đại tối đa khi di chuột qua biểu tượng", "Maximum zoom when the pointer is over an icon", "指针悬停在图标上时的最大放大比例", "포인터를 아이콘에 올렸을 때 최대 확대 비율"],
    ["Xem trước cửa sổ", "Window previews", "窗口预览", "창 미리 보기"],
    ["Rê chuột lên icon để xem ảnh trực tiếp các cửa sổ đang mở", "Hover over an icon to see live previews of its open windows", "将鼠标悬停在图标上即可查看已打开窗口的实时预览", "아이콘에 마우스를 올리면 열린 창의 실시간 미리 보기 표시"],
    ["Thanh trên cùng & Đồng hồ", "Top bar & clock", "顶部栏与时钟", "상단 바 및 시계"],
    ["Chiều cao thanh", "Bar height", "栏高度", "바 높이"],
    ["Độ cao của Menu bar ở cạnh trên màn hình", "Height of the Menu bar at the top of the screen", "屏幕顶部菜单栏的高度", "화면 위쪽 메뉴 막대의 높이"],
    ["Độ đậm nền", "Background opacity", "背景不透明度", "배경 불투명도"],
    ["Điều chỉnh độ trong suốt của nền Menu bar", "Adjust the transparency of the Menu bar's background", "调整菜单栏背景的透明度", "메뉴 막대 배경의 투명도를 조절합니다"],
    ["Định dạng ngày", "Date format", "日期格式", "날짜 형식"],
    ["Cách hiển thị ngày ở góc phải Menu bar", "How the date appears on the right of the Menu bar", "菜单栏右侧的日期显示方式", "메뉴 막대 오른쪽의 날짜 표시 방식"],
    ["Định dạng giờ", "Time format", "时间格式", "시간 형식"],
    ["Cách hiển thị đồng hồ trên Menu bar", "How the clock appears on the Menu bar", "菜单栏上的时钟显示方式", "메뉴 막대의 시계 표시 방식"],
    ["Khay hệ thống", "System tray", "系统托盘", "시스템 트레이"],
    ["Hiện icon khay hệ thống", "Show tray icons", "显示系统托盘图标", "트레이 아이콘 표시"],
    ["Chọn hiện trên thanh, đưa vào ngăn thu gọn (⌄) hoặc ẩn hẳn · Chuột giữa lên icon để chuyển nhanh · Kéo icon để đổi chỗ", "Show on the bar, move to the overflow (⌄) or hide · Middle-click an icon to switch quickly · Drag icons to reorder", "显示在栏上、移入溢出区（⌄）或隐藏 · 中键单击图标可快速切换 · 拖动图标可调整顺序", "바에 표시, 숨겨진 아이콘(⌄)으로 이동 또는 숨기기 · 아이콘을 가운데 클릭하면 빠르게 전환 · 끌어서 순서 변경"],
    ["Kích thước icon khay", "Tray icon size", "托盘图标大小", "트레이 아이콘 크기"],
    ["Cỡ icon khay trên Menu bar · tự thu nhỏ nếu thanh thấp hơn", "Size of tray icons on the Menu bar · shrinks to fit a lower bar", "菜单栏上托盘图标的大小 · 栏较矮时自动缩小", "메뉴 막대의 트레이 아이콘 크기 · 바가 낮으면 자동으로 축소"],
    ["Glasspier đang tạm tắt — danh sách icon khay sẽ tự cập nhật khi bạn bật lại Glasspier.", "Glasspier is paused — the tray icon list updates when you resume Glasspier.", "Glasspier 已暂停 — 恢复 Glasspier 后托盘图标列表会自动更新。", "Glasspier가 일시 중지됨 — Glasspier를 다시 켜면 트레이 아이콘 목록이 업데이트됩니다."],
    ["Bật mục trên để chọn hiện hoặc ẩn từng icon khay.", "Turn on the option above to show or hide each tray icon.", "打开上方选项即可逐个显示或隐藏托盘图标。", "위 항목을 켜면 트레이 아이콘을 하나씩 표시하거나 숨길 수 있습니다."],
    ["Chưa ghi nhận icon khay nào trên Menu bar.", "No tray icons on the Menu bar yet.", "菜单栏上还没有托盘图标。", "아직 메뉴 막대에 트레이 아이콘이 없습니다."],
    ["Chưa có ứng dụng nào được ghim — chuột phải vào icon trên Dock rồi chọn \"Giữ trong Dock\".", "No pinned apps yet — right-click an icon on the Dock and choose \"Keep in Dock\".", "还没有固定的应用 — 右键单击程序坞上的图标并选择“在程序坞中保留”。", "아직 고정된 앱이 없습니다 — Dock의 아이콘을 오른쪽 클릭하고 \"Dock에 유지\"를 선택하세요."],
    ["Màn hình đang kết nối ({})", "Connected displays ({})", "已连接的显示器（{}）", "연결된 디스플레이 ({})"],
    ["Màn hình {} (Chính)", "Display {} (Main)", "显示器 {}（主）", "디스플레이 {} (주)"],
    ["Màn hình {}", "Display {}", "显示器 {}", "디스플레이 {}"],
    ["{} × {} px  ·  Tỉ lệ {}%  ·  {}", "{} × {} px  ·  Scale {}%  ·  {}", "{} × {} 像素  ·  缩放 {}%  ·  {}", "{} × {} px  ·  배율 {}%  ·  {}"],
    ["Tuỳ chọn đa màn hình", "Multiple displays", "多显示器选项", "다중 디스플레이"],
    ["Dock và Menu bar trên mọi màn hình", "Dock and Menu bar on every display", "在所有显示器上显示程序坞和菜单栏", "모든 디스플레이에 Dock과 메뉴 막대 표시"],
    ["Tắt để chỉ hiển thị ở màn hình chính (đổi mục này sẽ tự khởi động lại Glasspier)", "Turn off to show them only on the main display (changing this restarts Glasspier)", "关闭后仅在主显示器上显示（更改此项会重启 Glasspier）", "끄면 주 디스플레이에만 표시 (변경하면 Glasspier가 다시 시작됨)"],
    ["Mỗi dock hiện ứng dụng của mọi màn hình", "Each Dock shows apps from all displays", "每个程序坞显示所有显示器上的应用", "각 Dock에 모든 디스플레이의 앱 표시"],
    ["Tắt để mỗi dock chỉ hiện cửa sổ đang mở trên màn hình tương ứng", "Turn off so each Dock only shows windows open on its own display", "关闭后每个程序坞只显示其所在显示器上的窗口", "끄면 각 Dock에 해당 디스플레이에 열린 창만 표시"],
    ["Hiện chỉ phát hiện 1 màn hình — cài đặt sẽ tự áp dụng khi bạn cắm thêm màn hình phụ.", "Only 1 display detected — these settings apply when you connect another one.", "目前只检测到 1 台显示器 — 连接其他显示器后这些设置会自动生效。", "디스플레이가 1개만 감지됨 — 다른 디스플레이를 연결하면 이 설정이 적용됩니다."],
    ["Mở file cấu hình", "Open settings file", "打开配置文件", "설정 파일 열기"],
    ["Thoát Glasspier", "Quit Glasspier", "退出 Glasspier", "Glasspier 종료"],
    ["Tìm cài đặt", "Find a setting", "查找设置", "설정 검색"],
    ["Đang hoạt động", "Running", "运行中", "실행 중"],
    ["Đang tạm tắt", "Paused", "已暂停", "일시 중지됨"],
    ["Quyền quản trị", "Administrator", "管理员权限", "관리자 권한"],
    ["Quyền thường", "Standard rights", "普通权限", "일반 권한"],
    ["Nâng quyền", "Elevate", "提升权限", "권한 상승"],
    ["Icon Dock · phóng to", "Dock icons · magnified", "程序坞图标 · 放大", "Dock 아이콘 · 확대"],
    ["Icon Dock", "Dock icons", "程序坞图标", "Dock 아이콘"],
    ["Menu bar · có khay", "Menu bar · with tray", "菜单栏 · 含托盘", "메뉴 막대 · 트레이 포함"],
    ["Tích hợp Windows", "Windows integration", "Windows 集成", "Windows 통합"],
    ["File Explorer dạng tab", "Tabbed File Explorer", "标签页式文件资源管理器", "탭 방식 파일 탐색기"],
    ["Một cửa sổ duy nhất · giữ Shift để mở riêng", "One window · hold Shift to open separately", "单一窗口 · 按住 Shift 单独打开", "창 하나 · Shift를 누르면 따로 열기"],
    ["Ẩn taskbar gốc", "Hide the Windows taskbar", "隐藏 Windows 任务栏", "Windows 작업 표시줄 숨기기"],
    ["Tự hiện lại khi tạm tắt hoặc thoát", "Comes back when you pause or quit", "暂停或退出时自动恢复", "일시 중지하거나 종료하면 다시 표시"],
    ["Giữ chỗ trên màn hình", "Reserve screen space", "保留屏幕空间", "화면 공간 확보"],
    ["Cửa sổ phóng to không che Dock và Menu bar", "Maximized windows don't cover the Dock and Menu bar", "最大化的窗口不会遮挡程序坞和菜单栏", "최대화한 창이 Dock과 메뉴 막대를 가리지 않음"],
    ["Lối tắt Start Menu", "Start menu shortcut", "“开始”菜单快捷方式", "시작 메뉴 바로 가기"],
    ["Tìm Glasspier ngay trong Start", "Find Glasspier right in Start", "在“开始”中直接找到 Glasspier", "시작에서 바로 Glasspier 찾기"],
    ["Khởi động cùng Windows", "Start with Windows", "开机启动", "Windows 시작 시 실행"],
    ["Thường", "Standard", "普通", "일반"],
    ["Quản trị", "Admin", "管理员", "관리자"],
    ["Khác", "More", "其他", "기타"],
    ["Gộp ngay", "Merge now", "立即合并", "지금 합치기"],
    ["Gộp cửa sổ File Explorer", "Merge File Explorer windows", "合并文件资源管理器窗口", "파일 탐색기 창 합치기"],
    ["Gom các cửa sổ đang mở thành tab", "Gather open windows into tabs", "将已打开的窗口合并为标签页", "열린 창을 탭으로 모으기"],
    ["Hiện", "Show", "显示", "표시"],
    ["Thu gọn", "Overflow", "溢出区", "숨김 영역"],
    ["Ẩn", "Hide", "隐藏", "숨기기"],
    ["Không đổi được cách khởi động (có thể bạn đã từ chối hộp thoại quyền quản trị).", "Couldn't change how Glasspier starts (you may have declined the administrator prompt).", "无法更改启动方式（你可能拒绝了管理员权限提示）。", "시작 방식을 바꾸지 못했습니다 (관리자 권한 요청을 거부했을 수 있습니다)."],
    ["Mở rộng menu", "Expand menu", "展开菜单", "메뉴 펼치기"],
    ["Thu gọn menu", "Collapse menu", "收起菜单", "메뉴 접기"],
    ["Đóng", "Close", "关闭", "닫기"],
    ["{}g {}p", "{}h {}m", "{} 小时 {} 分钟", "{}시간 {}분"],
    ["{} giờ", "{} h", "{} 小时", "{}시간"],
    ["{} phút", "{} min", "{} 分钟", "{}분"],
    ["Ngôn ngữ", "Language", "语言", "언어"],
    ["Giao diện app", "Display language", "界面语言", "표시 언어"],
    ["Nền tối", "Dark mode", "深色模式", "다크 모드"],
    ["Ánh sáng đêm", "Night light", "夜间模式", "야간 모드"],
    ["Máy bay", "Airplane", "飞行模式", "비행기 모드"],
    ["Phụ đề", "Captions", "字幕", "캡션"],
    ["Trợ năng", "Accessibility", "辅助功能", "접근성"],
    ["Studio", "Studio", "Studio", "Studio"],
    ["Truyền", "Cast", "投放", "캐스트"],
    ["Chiếu", "Project", "投影", "프로젝트"],
    ["Không có", "Not available", "不可用", "사용할 수 없음"],
    ["Chưa kết nối", "Not connected", "未连接", "연결 안 됨"],
    ["Không làm phiền", "Do Not Disturb", "勿扰模式", "방해 금지"],
    ["Âm thanh", "Sound", "声音", "사운드"],
    ["Không phát gì", "Not playing", "未在播放", "재생 중 아님"],
    ["{}% · đang sạc", "{}% · charging", "{}% · 正在充电", "{}% · 충전 중"],
    ["Xong", "Done", "完成", "완료"],
    ["Sửa điều khiển", "Edit Controls", "编辑控制项", "제어 항목 편집"],
    ["Máy này không có Wi-Fi", "This PC has no Wi-Fi", "这台电脑没有 Wi-Fi", "이 PC에는 Wi-Fi가 없습니다"],
    ["Mạng đang dùng", "Current Network", "当前网络", "현재 네트워크"],
    ["Mạng khác", "Other Networks", "其他网络", "다른 네트워크"],
    ["Cài đặt Wi-Fi…", "Wi-Fi Settings…", "Wi-Fi 设置…", "Wi-Fi 설정…"],
    ["Đầu ra", "Output", "输出", "출력"],
    ["Ứng dụng", "Apps", "应用", "앱"],
    ["Cài đặt âm thanh…", "Sound Settings…", "声音设置…", "사운드 설정…"],
    ["Pin", "Battery", "电池", "배터리"],
    ["Nguồn điện: Bộ sạc", "Power Source: Power Adapter", "电源：电源适配器", "전원: 전원 어댑터"],
    ["Nguồn điện: Pin", "Power Source: Battery", "电源：电池", "전원: 배터리"],
    ["Còn khoảng {}", "About {} left", "大约还剩 {}", "약 {} 남음"],
    ["Đang tính thời gian còn lại", "Estimating time left", "正在估算剩余时间", "남은 시간 계산 중"],
    ["Tiết kiệm pin…", "Battery Saver…", "节电模式…", "배터리 절약 모드…"],
    ["Cài đặt pin…", "Battery Settings…", "电池设置…", "배터리 설정…"],
    ["Thông báo", "Notifications", "通知", "알림"],
    ["Xoá tất cả", "Clear All", "全部清除", "모두 지우기"],
    ["Đang đọc thông báo…", "Reading notifications…", "正在读取通知…", "알림을 읽는 중…"],
    ["Windows chưa cho Glasspier đọc thông báo", "Windows does not let Glasspier read notifications yet", "Windows 尚未允许 Glasspier 读取通知", "Windows가 아직 Glasspier의 알림 읽기를 허용하지 않습니다"],
    ["Cho phép…", "Allow…", "允许…", "허용…"],
    ["Không có thông báo mới", "No new notifications", "没有新通知", "새 알림 없음"],
    ["Xem thêm {} ứng dụng", "{} more apps", "还有 {} 个应用", "앱 {}개 더 보기"],
    ["bây giờ", "now", "现在", "지금"],
    ["{} ngày", "{}d", "{} 天", "{}일"],
    ["Bảng kiểu macOS", "macOS-style panels", "macOS 风格面板", "macOS 스타일 패널"],
    ["Bấm nút trạng thái, Wi-Fi, pin hay ngày giờ thì mở bảng kiểu macOS thay cho bảng của Windows", "Clicking the status button, Wi-Fi, battery or clock opens macOS-style panels instead of the Windows ones", "点击状态按钮、Wi-Fi、电池或时钟时，打开 macOS 风格的面板，而不是 Windows 的面板", "상태 버튼, Wi-Fi, 배터리, 시계를 클릭하면 Windows 패널 대신 macOS 스타일 패널이 열립니다"],
    ["Thu lại", "Show Less", "收起", "간략히 보기"],
    ["Xem thêm", "Show More", "展开", "더 보기"],
    ["Phát Wi-Fi", "Hotspot", "移动热点", "핫스팟"],
    ["Chia sẻ gần", "Nearby share", "就近共享", "근거리 공유"],
    ["Mật khẩu", "Password", "密码", "암호"],
    ["Kết nối", "Connect", "连接", "연결"],
    ["Đang kết nối…", "Connecting…", "正在连接…", "연결 중…"],
    ["Không kết nối được. Bạn kiểm tra lại mật khẩu nhé.", "Could not connect. Please check the password.", "无法连接，请检查密码。", "연결할 수 없습니다. 암호를 확인하세요."],
    ["Mật khẩu Wi-Fi không có dấu: hãy tắt bộ gõ tiếng Việt.", "Wi-Fi passwords are plain letters: turn the input method off.", "Wi-Fi 密码只含英文字符：请关闭输入法。", "Wi-Fi 암호는 영문입니다: 입력기를 꺼 주세요."],
    ["Ít nhất 8 ký tự. Enter để kết nối.", "At least 8 characters. Enter to connect.", "至少 8 个字符，按 Enter 连接。", "8자 이상. Enter로 연결합니다."],
    ["Ngắt kết nối", "Disconnect", "断开连接", "연결 끊기"],
    ["Hôm nay", "Today", "今天", "오늘"],
    ["Đã kết nối, bảo mật", "Connected, secured", "已连接，安全", "연결됨, 보안"],
    ["Đã kết nối, không bảo mật", "Connected, open", "已连接，开放", "연결됨, 개방형"],
    ["Không có Internet", "No Internet", "无 Internet 连接", "인터넷 없음"],
    ["Cần đăng nhập. Bấm để mở trang.", "Sign-in needed. Click to open the page.", "需要登录，点击打开页面。", "로그인이 필요합니다. 클릭하여 페이지를 여세요."],
    ["Đang tìm mạng…", "Looking for networks…", "正在查找网络…", "네트워크 찾는 중…"],
    ["Xem tất cả ({})", "Show All ({})", "显示全部 ({})", "모두 보기 ({})"],
    ["Mạng ẩn…", "Hidden Network…", "隐藏的网络…", "숨겨진 네트워크…"],
    ["Tên mạng", "Network name", "网络名称", "네트워크 이름"],
    ["Để trống mật khẩu nếu mạng không có.", "Leave the password empty if there is none.", "如果网络没有密码，请留空。", "비밀번호가 없으면 비워 두세요."],
    ["Không kết nối được. Bạn kiểm tra lại tên và mật khẩu nhé.", "Could not connect. Check the name and the password.", "无法连接，请检查名称和密码。", "연결할 수 없습니다. 이름과 비밀번호를 확인하세요."],
    ["Tự động kết nối", "Connect automatically", "自动连接", "자동으로 연결"],
    ["Quên mạng này", "Forget This Network", "忘记此网络", "이 네트워크 지우기"],
    ["Bấm lần nữa để quên", "Click again to forget", "再次点击以忘记", "다시 클릭하면 지워집니다"],
    ["Mạng này do tổ chức của bạn quản lý.", "Your organization manages this network.", "此网络由你的组织管理。", "조직에서 관리하는 네트워크입니다."],
    ["{} thiết bị", "{} devices", "{} 台设备", "기기 {}대"],
    ["Máy này không có Bluetooth", "This PC has no Bluetooth", "此电脑没有蓝牙", "이 PC에는 Bluetooth가 없습니다"],
    ["Đang dùng", "In Use", "正在使用", "사용 중"],
    ["Đã kết nối", "Connected", "已连接", "연결됨"],
    ["Đã ghép nối", "Paired", "已配对", "페어링됨"],
    ["Không thấy thiết bị", "Not found", "未找到设备", "기기를 찾을 수 없음"],
    ["Thêm thiết bị…", "Add Device…", "添加设备…", "기기 추가…"],
    ["Cài đặt Bluetooth…", "Bluetooth Settings…", "蓝牙设置…", "Bluetooth 설정…"],
    ["Thông báo mới", "New notification", "新通知", "새 알림"],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_follows_windows_unless_one_is_chosen() {
        // primary language ids: 0x09 English, 0x2A Vietnamese, 0x04 Chinese, 0x12 Korean
        assert_eq!(resolve("auto", 0x042A), Lang::Vi);
        assert_eq!(resolve("auto", 0x0804), Lang::Zh);
        assert_eq!(resolve("auto", 0x0404), Lang::Zh);
        assert_eq!(resolve("auto", 0x0412), Lang::Ko);
        assert_eq!(resolve("auto", 0x0409), Lang::En);
        assert_eq!(resolve("auto", 0x040C), Lang::En, "French Windows: English");
        assert_eq!(resolve("", 0x042A), Lang::Vi);
        assert_eq!(resolve("ko", 0x042A), Lang::Ko);
        assert_eq!(resolve("en", 0x042A), Lang::En);
        assert_eq!(resolve("vi", 0x0409), Lang::Vi);
        assert_eq!(resolve("zh", 0x0409), Lang::Zh);
    }

    #[test]
    fn english_is_the_default_whatever_the_windows_language() {
        let default = crate::config::Config::default().language;
        assert_eq!(resolve(&default, 0x0412), Lang::En, "Korean Windows");
        assert_eq!(resolve(&default, 0x042A), Lang::En, "Vietnamese Windows");
    }

    #[test]
    fn a_string_is_looked_up_by_its_vietnamese_source() {
        assert_eq!(lookup(Lang::En, "Thùng rác"), "Trash");
        assert_eq!(lookup(Lang::Zh, "Thùng rác"), "回收站");
        assert_eq!(lookup(Lang::Ko, "Thùng rác"), "휴지통");
        assert_eq!(lookup(Lang::Vi, "Thùng rác"), "Thùng rác");
        // not in the table (yet): the source text, rather than nothing
        assert_eq!(lookup(Lang::En, "Chưa dịch"), "Chưa dịch");
    }

    #[test]
    fn placeholders_are_filled_in_order() {
        assert_eq!(fill("Màn hình {} ({})", &["2", "Chính"]), "Màn hình 2 (Chính)");
        assert_eq!(fill("{} × {} px", &["1920", "1080"]), "1920 × 1080 px");
        assert_eq!(fill("no args", &[]), "no args");
    }

    fn placeholders(s: &str) -> (usize, usize) {
        (s.matches("{}").count(), s.matches("%1").count())
    }

    #[test]
    fn every_row_has_all_four_languages_with_the_same_placeholders() {
        let mut seen = std::collections::HashSet::new();
        for row in TABLE {
            assert!(seen.insert(row[0]), "listed twice: {}", row[0]);
            for (i, s) in row.iter().enumerate() {
                assert!(!s.trim().is_empty(), "missing language {i} for {}", row[0]);
                assert_eq!(placeholders(s), placeholders(row[0]), "placeholders differ in language {i}: {s}");
            }
        }
    }

    #[test]
    fn every_string_the_code_translates_is_in_the_table() {
        let call = regex_lite_tr();
        let mut missing = vec![];
        for entry in std::fs::read_dir("src").unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") || path.ends_with("i18n.rs") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            for key in call(&src) {
                if !TABLE.iter().any(|r| r[0] == key) {
                    missing.push(format!("{}: {key}", path.display()));
                }
            }
        }
        assert!(missing.is_empty(), "no translation for:\n{}", missing.join("\n"));
    }

    /// The string literals passed to `tr(` / `trf(` (plain "..." literals, escapes kept as written).
    fn regex_lite_tr() -> impl Fn(&str) -> Vec<String> {
        |src: &str| {
            let mut out = vec![];
            for pat in ["tr(\"", "trf(\""] {
                let mut rest = src;
                while let Some(i) = rest.find(pat) {
                    let before = rest[..i].chars().last();
                    rest = &rest[i + pat.len()..];
                    if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                        continue; // e.g. `str("` or `attr("`
                    }
                    let mut end = 0;
                    let b = rest.as_bytes();
                    while end < b.len() && !(b[end] == b'"' && (end == 0 || b[end - 1] != b'\\')) {
                        end += 1;
                    }
                    out.push(rest[..end].replace("\\\"", "\"").replace("\\n", "\n"));
                    rest = &rest[end..];
                }
            }
            out
        }
    }
}
