# Taskbar Widget

Bản mặc định viết bằng Rust cho Windows 10/11 x64. Widget hiển thị chỉ số hệ thống và pin thiết bị trong hai dải trên taskbar. Nhấp chuột phải vào dải để mở bảng số đo. Khi taskbar hết chỗ, có thể mở bảng từ biểu tượng trong khay hệ thống.

## Xem trước giao diện

Taskbar Widget tự chuyển giữa giao diện sáng và tối theo chế độ màu hệ thống của Windows.

Trên cả 5 thẻ, đề mục dùng **Segoe UI Bold 16 px**. Tên thiết bị, số đo, nhãn và giá trị cài đặt dùng **Segoe UI Semibold 15 px**. Mỗi dòng cao 43 px. Tùy chọn **General → Text size** chỉ thay đổi cỡ chữ trên taskbar.

| Giao diện sáng | Giao diện tối |
|:---:|:---:|
| ![Dải chỉ số trên taskbar · sáng](docs/screenshots/strip-light.png) | ![Dải chỉ số trên taskbar · tối](docs/screenshots/strip-dark.png) |
| ![Overview hiển thị mức pin của các thiết bị Bluetooth · sáng](docs/screenshots/overview-light.png) | ![Overview hiển thị mức pin của các thiết bị Bluetooth · tối](docs/screenshots/overview.png) |

Trong **Overview**, bấm biểu tượng con mắt để ẩn hoặc hiện từng mục trên taskbar. Cuộn xuống để xem CPU, GPU, RAM và các chỉ số khác.

<details>
<summary>Xem chỉ số hệ thống và bốn thẻ cài đặt ở cả hai chế độ màu</summary>

| Giao diện sáng | Giao diện tối |
|:---:|:---:|
| ![Overview hiển thị các chỉ số hệ thống · sáng](docs/screenshots/readings-light.png) | ![Overview hiển thị các chỉ số hệ thống · tối](docs/screenshots/readings-dark.png) |
| ![System · Chọn vị trí và chu kỳ cập nhật chỉ số · sáng](docs/screenshots/system-light.png) | ![System · Chọn vị trí và chu kỳ cập nhật chỉ số · tối](docs/screenshots/system.png) |
| ![Bluetooth · Tùy chỉnh cách hiển thị pin · sáng](docs/screenshots/bluetooth-light.png) | ![Bluetooth · Tùy chỉnh cách hiển thị pin · tối](docs/screenshots/bluetooth-dark.png) |
| ![General · Cỡ chữ và khởi động cùng Windows · sáng](docs/screenshots/general-light.png) | ![General · Cỡ chữ và khởi động cùng Windows · tối](docs/screenshots/general-dark.png) |
| ![Tools · Cập nhật và hỗ trợ · sáng](docs/screenshots/tools-light.png) | ![Tools · Cập nhật và hỗ trợ · tối](docs/screenshots/tools-dark.png) |

</details>

Trong **System** và **Bluetooth**, chọn **Left** hoặc **Right** để đặt từng nhóm ở bên trái hoặc bên phải thanh tác vụ. Bạn có thể đặt chu kỳ cập nhật riêng cho mỗi nhóm.

*Các ảnh dùng dữ liệu mẫu. Dải taskbar được minh họa với cỡ chữ 12 px.*

## Tải và chạy

Từ phiên bản 1.3.1, chỉ cần một file `TaskbarWidget.exe`. Tải từ [GitHub Releases](https://github.com/btanh258/TaskbarWidget/releases) hoặc biên dịch từ mã nguồn. Đặt file trong thư mục riêng mà bạn tin cậy và có thể ghi, sau đó mở file và chấp thuận yêu cầu quyền quản trị của Windows. Nếu hủy, widget sẽ thoát. Ứng dụng chạy tại chỗ và không tự tạo bản sao trong Program Files hay LocalAppData.

- **Khởi động cùng Windows** — Bật **General → Start with Windows** để đăng ký đường dẫn hiện tại. Windows có thể hiện UAC mỗi lần đăng nhập. Sau khi đổi tên hoặc di chuyển file, mở lại và bật tùy chọn ở vị trí mới.
- **Chuyển từ bản cài cũ** — Thoát widget cũ trước khi chạy bản portable. Khi bạn bật khởi động cùng Windows trong bản mới, ứng dụng thay đường dẫn khởi động cũ và vô hiệu hóa tác vụ quản trị cũ nếu nhận diện được đúng tác vụ của widget. Các file đã cài trước đó vẫn được giữ nguyên.
- **Cập nhật** — Chọn **Tools → Check for updates**. Sau khi bạn đồng ý, widget tải bản mới, kiểm tra SHA-256, thoát, thay file tại đúng đường dẫn cũ rồi mở lại. Widget dọn file tạm và bản sao lưu sau khi cập nhật thành công.
- **Cấu hình** — Widget tiếp tục dùng `%APPDATA%\TaskbarWidget\settings.txt`. Nếu nhập thông tin của tài khoản quản trị khác khi Windows yêu cầu, cấu hình và tùy chọn khởi động sẽ thuộc tài khoản đó.

```powershell
.\dist\TaskbarWidget.exe
.\dist\TaskbarWidget.exe --demo --welcome
.\dist\TaskbarWidget.exe --dump "$env:TEMP\TaskbarWidget.txt"
```

Chế độ `--dump` lấy hai mẫu để tính CPU, GPU, công suất và tốc độ mạng. Nhiệt độ CPU dùng PawnIO nếu driver cho phép, sau đó thử thermal zone của Windows. Số watt CPU cần PawnIO cùng quyền truy cập driver. Các số đo GPU phụ thuộc vào driver và bộ đếm Windows.

## Biên dịch

Cần Rust stable với target `x86_64-pc-windows-msvc`, Visual Studio Build Tools có bộ công cụ C++ và Windows SDK. Cargo lấy phiên bản các thư viện từ `Cargo.lock`.

```powershell
.\build.ps1           # dist\TaskbarWidget.exe
.\build.ps1 -Test     # Chạy kiểm thử Rust và tạo bản release
.\build.ps1 -Portable # Chép thêm bản release ra thư mục dự án
```

## Hiệu năng chạy nền

Hai luồng đọc thiết bị và hệ thống chờ theo chu kỳ riêng. Với cấu hình mặc định, widget đọc chỉ số hệ thống mỗi 2 giây và pin mỗi 60 giây. Khi bảng đóng, widget dừng quét nhóm bị tắt và bỏ qua các bộ đếm không cần hiển thị. Widget đọc tải CPU qua GetSystemTimes, lưu lượng mạng qua GetIfTable2, tải GPU và VRAM qua PerfLib V2. Nếu cảm biến CPU không trả nhiệt độ, widget thử đọc vùng nhiệt của Windows. Widget đọc thời gian nhàn rỗi của PhysicalDisk trực tiếp từ Windows để tính phần trăm hoạt động của ổ đĩa. PDH chỉ được dùng khi cách đọc trực tiếp không khả dụng. Khi rời Overview hoặc Tools, widget ngừng đọc các nhóm bị ẩn trên taskbar và giải phóng bộ đệm đọc ổ đĩa nếu Disk bị ẩn. Khi nhận được thông báo khóa phiên Windows, widget tạm dừng lấy mẫu hệ thống, quét thiết bị và đo bố cục taskbar. Các tác vụ này tiếp tục khi mở khóa.

Widget đo lại vị trí nút taskbar khi Explorer báo thay đổi bố cục. Nếu nhận được thông báo từ Explorer và kích thước taskbar cùng vùng khay hệ thống vẫn ổn định, widget kiểm tra nhanh mỗi 10 giây và quét đầy đủ sau khoảng 30 giây. Dải taskbar dùng lại kích thước chữ đã đo cho các mục không thay đổi. Bảng điều khiển dùng lại bộ đệm khi cuộn và giải phóng bộ đệm khi đóng. Khi thiết bị đang xả, biểu tượng và phần trăm pin chuyển cam dưới 20% và nhấp nháy dưới 10% (hiện 750 ms, ẩn 750 ms). Khi sạc, cảnh báo tắt.

Để gỡ bản portable, tắt **General → Start with Windows**, chọn **Quit widget** rồi xóa file `TaskbarWidget.exe`. Bạn có thể giữ lại cấu hình để dùng lần sau.

Trên máy Windows có Radeon 780M và hai thiết bị Bluetooth, hai bản chạy song song với bảng đóng, cùng chu kỳ 2 giây / 60 giây và tắt kiểm tra cập nhật. Sau 10 giây khởi động, lấy 12 mẫu bộ nhớ cách nhau 5 giây và đo chênh lệch CPU time của từng tiến trình. Bản C# đối chiếu dùng tên mutex/event và thư mục cấu hình riêng để chạy cùng phiên Windows.

| Trong lần đo 60 giây | C# | Rust |
|---|---:|---:|
| Bộ nhớ riêng trung bình (Private Bytes) | 50,5 MiB | 9,1 MiB |
| Bộ nhớ thường trú trung bình (Working Set) | 73,1 MiB | 29,8 MiB |
| Thời gian CPU tích lũy | 1,48 giây | 0,38 giây |

## Nguồn gốc

Taskbar Widget phát triển từ Battery Bar 1.3.0 của cappucinudev (MIT) và [TraySense 1.2](https://github.com/DMTWEAKS/TraySense) (AGPL-3.0). Các phép đo so sánh phía trên sử dụng bản C# 1.2.37.

## Giấy phép

Bản gộp này phát hành theo **AGPL-3.0** (`LICENSE`, từ TraySense) vì có
code port từ TraySense. Code gốc Battery Bar là MIT (`LICENSE-BatteryBar`).
Module PawnIO trong `pawnio/` là LGPL-2.1, xem `THIRD_PARTY.md` và
`pawnio/COPYING`. Nếu bạn chia sẻ bản sửa đổi, phải công bố toàn bộ mã
nguồn theo AGPL-3.0 và giữ lại các ghi chú bản quyền.
