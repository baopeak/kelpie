# Phase 5: Remote Screen & Browser Takeover — Đổi cửa sổ Live, Cuộn khi Zoom & Dán Clipboard

**Ưu tiên:** P2 (hoàn thiện các điểm nghẽn tốc độ lớn còn lại khi điều khiển máy tính từ xa, nối tiếp Phase 2 của `plans/261210-1050-phone-screen-remote-ui/plan.md`).
**Tầng ảnh hưởng:** Phone (`app/phone/src/screen-view.tsx`, `screen.ts`, `phone-state.ts`), Daemon (`crates/kelpied/src/mobile/verbs.rs`, `crates/kelpied/src/screen.rs`), Helper (`crates/kelpie-screen/`), Protocol (`crates/kelpie-proto/src/lib.rs` — tăng 1 `API_LEVEL`).
**Phụ thuộc:** Phase 1 (ổn định bàn phím & viewport trước).
**Ước lượng:** 2.5 ngày.

---

## 1. Các điểm nghẽn thao tác thực tế khi dùng Remote Screen hiện nay

1. **Đang zoom 2.5× để đọc code trên IDE mà không cuộn trang được (`screen-view.tsx:55`, `screen.ts`)**:
   - Hiện tại khi `zoom > 1`, trượt 2 ngón bị chiếm dụng để kéo khung nhìn (pan viewport), buộc người dùng phải bấm `Fit` thu bé toàn bộ màn hình → cuộn mù → lại chụm tay zoom 2.5× vào đúng chỗ cũ.
2. **Đổi cửa sổ / màn hình phải dừng phiên rồi mở lại từ đầu (`screen-view.tsx:163-182`)**:
   - Khi đang xem cửa sổ Kelpie muốn chuyển nhanh sang VS Code hoặc màn hình phụ (Monitor 2) để kiểm tra lỗi/đăng nhập, người dùng phải bấm `Stop` → mở lại `Xem màn hình máy tính` → chờ liệt kê → khởi tạo lại WebRTC.
3. **Dán đoạn code / prompt nhiều dòng lên máy tính bị chậm & lỗi thụt lề (`screen-view.tsx:725-738`)**:
   - `remoteScreens.type()` gõ từng cụm ký tự qua `SendInput` / `CGEventPost`. Khi dán 30 dòng code hoặc chuỗi JSON/URL vào VS Code / terminal trên PC, IDE tự đóng ngoặc/tự thụt dòng làm hỏng cấu trúc mã và mất 2–5 giây mới gõ xong.

---

## 2. Thiết kế 3 nâng cấp tốc độ cao

### 2.1. Cuộn mượt ngay khi đang phóng to (Zoomed Scroll — Phone only, không đổi wire)
- **Quick Scroll Rail (mép phải khung hình khi `view().zoom > 1.05`)**:
  - Hiển thị 1 dải cảm ứng mảnh bán trong suốt (`28px` thị giác, `44px` vùng chạm từ mép phải, tự mờ đi sau 3 giây không chạm giống `.screen-fab`) hoặc cụm 2 nút nổi gọn **`▲ / ▼`** (giữ để cuộn liên tục, chạm để cuộn từng nấc) ngay cạnh mép phải — không chiếm diện tích ảnh, chạm giữ mượt mà để cuộn mã nguồn/trang web ngay tại vị trí con trỏ trong khi vẫn giữ nguyên mức phóng đại 2.5×!
- **Chế độ chuyển nhanh 2 ngón (`Cuộn` vs `Kéo khung`)**:
  - Khi đang `zoom > 1.05`, trong thanh công cụ hoặc góc trên hiện 1 pill nhỏ (`2 ngón: Kéo khung ⇄ Cuộn`): cho phép người dùng lật nhanh trượt 2 ngón sang gửi `wheel` ngay cả khi đang zoom (khi cần dịch khung hình, chỉ cần rê con trỏ tới sát mép — tính năng auto-pan cạnh màn hình đã có sẵn trong `screen.ts` — hoặc chụm/mở 2 ngón để pinch-pan!).

### 2.2. Đổi nhanh mục tiêu (Màn hình / Cửa sổ) ngay trong phiên Live (`sc_switch` hoặc dùng lại luồng `screens` + `sc_start` mượt)
- Trong `screen-menu` (`app/phone/src/screen-view.tsx:907-939`):
  - Thêm mục **"Đổi màn hình / cửa sổ" (`Switch screen`)**: gọi lại `Verb::Screens` để lấy danh sách màn hình/cửa sổ hiện có (nhóm *Màn hình*, *Kelpie & trình soạn mã*, *Cửa sổ khác*) hiển thị ngay dạng danh sách gọn trong menu.
  - Chọn mục tiêu mới → gửi `sc_switch` (hoặc tái sử dụng phiên WebRTC đang mở trong `kelpied`/`kelpie-screen` bằng cách đổi nguồn capture mà không cần thiết lập lại kết nối ICE/DTLS từ đầu nếu cùng kết nối; fallback tự động về `sc_stop` + `sc_start` nếu daemon cũ hơn `API_LEVEL` mới).
  - Thời gian chuyển từ Monitor 1 sang VS Code giảm từ ~4–6 giây xuống **< 500ms** (không cần qua lại Face ID nếu vẫn cùng phiên điều khiển đang hoạt động — tuân thủ đúng hợp đồng bảo mật: quyền `control` đã được xác thực khi bắt đầu phiên).

### 2.3. Dán nguyên khối qua Clipboard máy tính (`Verb::ScPaste` — Write-only an toàn)
- **Động lực & Bảo mật (`docs/architecture.md`):**
  - Khai báo verb mới `sc_paste` trong `crates/kelpied/src/mobile/verbs.rs` thuộc quyền `Permission::Control` (chỉ hoạt động khi thiết bị đang giữ phiên Remote Screen hoạt động và chưa bị khóa/thu hồi quyền; chặn kích thước tối đa `64 KiB` text UTF-8).
  - **Write-only mặc định**: chỉ đẩy văn bản từ điện thoại vào clipboard máy tính và phát tổ hợp dán chuẩn theo OS (`Ctrl+V` trên Windows, `⌘V` trên macOS; tùy chọn `Ctrl+Shift+V` cho terminal Linux/Windows Terminal), **không** đọc trộm clipboard sẵn có trên máy tính về điện thoại.
  - Trước khi ghi đè clipboard máy tính, có thể lưu tạm text clipboard cũ trên máy tính (tùy chọn khôi phục sau 500ms nếu nhỏ hơn 1 MiB) để không làm mất nội dung người dùng đang copy dở trên PC!
- **Giao diện trên `ScreenView` (`app/phone/src/screen-view.tsx`):**
  - Trong tab `Tools` (`compose-tools`) và khi ô nhập chứa văn bản dài (> 80 ký tự hoặc nhiều hơn 2 dòng): hiển thị nút **`Dán khối (⌘V/⌃V)`** ngay cạnh nút gửi thường (chỉ hiện khi `daemonApi() >= SCREEN_PASTE_API`, tự ẩn gọn với daemon cũ).
  - Luôn hiển thị phản hồi rõ ràng (`"Đã dán vào máy tính"` / `"Không dán được — thử gõ từng chữ"`).

---

## 3. Thay đổi ranh giới giao thức (Boundary Contract)

Cập nhật đồng bộ tất cả các tầng theo đúng `AGENTS.md`:
1. `crates/kelpie-proto/src/lib.rs`: tăng `API_LEVEL` thêm 1 và ghi chú tài liệu cho `sc_paste` / `sc_switch`.
2. `crates/kelpied/src/mobile/verbs.rs`: thêm `Verb::ScPaste` (và `Verb::ScSwitch`), gắn quyền `Permission::Control`, cập nhật đầy đủ test bảng đóng `the_table_is_closed_and_every_verb_has_its_permission`.
3. `crates/kelpied/src/screen.rs` + `crates/kelpie-screen/`: xử lý `paste` (set clipboard + gửi `Ctrl+V`/`⌘V`, kiểm tra giới hạn 64 KiB, tôn trọng revoke < 1s) và `switch` target.
4. `app/phone/src/link.ts`, `phone-state.ts`, `screen.ts`, `screen-view.tsx`: gửi verb mới có kiểm tra `daemonApi()`, fallback an toàn cho daemon cũ.
5. Tài liệu: cập nhật `docs/architecture.md`, `docs/user-guide.md`, `docs/user-guide.vi.md`, `app/src/locales/vi/screen.json`.

---

## 4. Kiểm thử & Nghiệm thu Phase 5

- **Rust tests (`cargo test -p kelpie-proto -p kelpied`):**
  - Bảng đóng `Verb`: `sc_paste` / `sc_switch` đòi `Permission::Control`, từ chối device quyền `read`/`write`, từ chối khi không có phiên screen đang chạy, từ chối payload > 64 KiB, dừng ngay khi thu hồi quyền (`revoke`).
- **Vitest (`app/phone/src/screen.test.ts`):**
  - Kiểm tra Gesture chế độ `zoomScroll` gửi `wheel` đúng tọa độ con trỏ khi `zoom = 2.5` mà không thay đổi `view`.
  - Kiểm tra nút `Dán khối` tự ẩn khi `daemonApi() < SCREEN_PASTE_API`.
- **E2E (`scripts/e2e/screen_phone.py`, daemon cô lập):**
  - Zoom 2.5× → dùng Quick Scroll Rail & chế độ cuộn 2 ngón → kiểm tra gói `wheel` đi ra trong khi `view.zoom` giữ nguyên 2.5×.
  - Đổi target trong menu Live → xác nhận khung hình chuyển sang target mới mà không cần quay về Picker.
  - Kiểm tra `Dán khối` với chuỗi tiếng Việt 20 dòng + thụt lề 4 spaces → đến đích nguyên vẹn.
